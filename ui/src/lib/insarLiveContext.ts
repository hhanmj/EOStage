/**
 * WS2 — structured InSAR process snapshot producer.
 *
 * `buildInsarLiveContextSnapshot` turns the InSAR processing page's local state
 * into the passive, read-only `AgentInsarLiveContextSnapshot` defined by the
 * generated v3 contracts. It is deliberately a closed whitelist: callers can
 * only supply the named fields below, and every string value is scrubbed of
 * credentials, cookies, bearer tokens, API keys, e-mail addresses, secret URL
 * query values, local absolute paths and long tracebacks before it can reach
 * the snapshot. The builder then enforces a per-field and total byte budget and
 * finally validates its own output; oversized or unsafe content is re-trimmed
 * or dropped before it is returned.
 *
 * The desktop already redacts and cuts the snapshot to its own budget; the
 * backend re-sanitizes the same payload (`context_sanitize.rs`) and never
 * trusts the client. This module is the desktop half of that contract.
 *
 * Wire note: the generated contract types `recent_errors` as `string[]` (the
 * Rust side stores `Vec<String>` and uses `deny_unknown_fields`), so each
 * recent error keeps its `{module, error_code, message, occurred_at}` identity
 * encoded inside one bounded string rather than as a nested object.
 */
import type {
  AgentInsarLiveContextSnapshot,
  AgentInsarResultMetrics,
} from "./generated/v3-contracts";

export type { AgentInsarLiveContextSnapshot } from "./generated/v3-contracts";

export const INSAR_LIVE_CONTEXT_SCHEMA_VERSION = 1;
/** Serialized hard ceiling for the passive context payload. */
export const INSAR_LIVE_CONTEXT_MAX_BYTES = 6 * 1024;
/** Maximum sample pairs kept from the staged network. */
export const INSAR_LIVE_CONTEXT_MAX_SAMPLE_PAIRS = 8;
/** Maximum recent cloud jobs kept. */
export const INSAR_LIVE_CONTEXT_MAX_RECENT_JOBS = 8;
/** Maximum recent error summaries kept. */
export const INSAR_LIVE_CONTEXT_MAX_RECENT_ERRORS = 3;
/** Maximum characters for a single diagnostic / error summary. */
export const INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS = 240;
/** Maximum characters for any other free-text value. */
export const INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS = 1024;
/** Maximum completed pipeline steps kept. */
export const INSAR_LIVE_CONTEXT_MAX_COMPLETED_STEPS = 16;

const REDACTED = "[redacted]";
const EMAIL_PLACEHOLDER = "[redacted-email]";
const LOCAL_PATH_PLACEHOLDER = "[local-path]";
const TRACEBACK_PLACEHOLDER = "[traceback truncated]";
const GENERIC_TRUNCATION_PLACEHOLDER = "[truncated]";

/**
 * Per-field caps for the mandatory core. Keeping these small guarantees the
 * mandatory bytes always fit the budget even after optional fields are gone.
 */
const MANDATORY_FIELD_MAX = {
  active_module: 8,
  stage: 48,
  stage_label: 96,
  earthdata_status: 32,
  mintpy_version: 64,
  currency_unit: 16,
  pipeline_status: 48,
} as const;
/** Cap for the (optional, trimmable) inversion network summary. */
const NETWORK_SUMMARY_MAX = INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS;
/** Budget reserved for the mandatory core before optional fields are added. */
const MANDATORY_MAX_BYTES = Math.floor(INSAR_LIVE_CONTEXT_MAX_BYTES * 0.7);

const SAMPLE_PAIR_ID_MAX = 128;
const JOB_FIELD_MAX = 128;
const COMPLETED_STEP_MAX = 64;
const STATUS_KEY_MAX = 32;

/** One sample pair from the staged SBAS network. Identity only, no geometry. */
export interface InsarSamplePairInput {
  reference: string;
  secondary: string;
}

/** One tracked HyP3 job, reduced to a safe identity + status summary. */
export interface InsarCloudJobInput {
  jobId: string;
  jobType: string;
  status: string;
  deployment?: string | null;
}

/** Canonical quality identity and numeric diagnostics copied from Step 05 verdict. */
export interface InsarModeQualityContextInput {
  status: string;
  base_mode: string;
  corrected_mode: string;
  verdict_id: string;
  reasons?: ReadonlyArray<{ code: string }>;
  metrics?: {
    stable_rms?: {
      no_median_mm?: number | null;
      corrected_median_mm?: number | null;
    } | null;
    dem_correlation?: {
      no?: number | null;
      corrected?: number | null;
    } | null;
    valid_pixels?: {
      retention_ratio?: number | null;
    } | null;
    high_signal_retention?: {
      retention_ratio?: number | null;
    } | null;
  } | null;
}

/** Optional scientific overview statistics encoded into existing v3 summary fields. */
export interface InsarOverviewMetricsContextInput {
  min_mm_yr?: number | null;
  max_mm_yr?: number | null;
  mean_mm_yr?: number | null;
  p98_abs_mm_yr?: number | null;
  sigma_mad_mm_yr?: number | null;
  valid_pixels?: number | null;
  min_spatial_coh?: number | null;
}

/** Optional single-pair D-InSAR metrics encoded strictly into existing v3 summary fields. */
export interface InsarDinsarPairContextInput {
  pairId?: string | null;
  referenceDate?: string | null;
  secondaryDate?: string | null;
  passDirection?: string | null;
  baselineM?: number | null;
  activeLayerKind?: string | null;
  wrappedSource?: string | null;
  fringeScale?: number | null;
  fringeMm?: number | null;
  minMm?: number | null;
  maxMm?: number | null;
  p98Mm?: number | null;
  medianCoherence?: number | null;
  validRatio?: number | null;
  referenceLat?: number | null;
  referenceLon?: number | null;
}

/** One captured diagnostic; the four fields are encoded into a bounded string. */
export interface InsarRecentErrorInput {
  module?: string | null;
  errorCode?: string | null;
  message: string;
  /** Real occurrence time; when unknown it must stay unknown (never `captured_at`). */
  occurredAt?: string | null;
}

/**
 * The closed input surface. Every value here is mapped to a named whitelist
 * field; nothing else from page state ever enters the snapshot.
 */
export interface InsarLiveContextInput {
  /** ISO timestamp; defaults to the build time when omitted. Tests pin this. */
  capturedAt?: string;
  activeModule: string;
  stage?: string;
  stageLabel: string;

  earthdataReady: boolean;
  earthdataStatus: string;
  mintpyReady: boolean;
  mintpyVersion?: string | null;

  remainingCredits?: number | null;
  quotaLimit?: number | null;
  estimatedPendingCost?: number | null;
  currencyUnit?: string | null;

  sceneCount: number;
  pairCount: number;
  multiBurstPairCount?: number | null;
  samplePairs?: readonly InsarSamplePairInput[];

  countsByStatus?: Readonly<Record<string, number>>;
  recentJobs?: readonly InsarCloudJobInput[];

  stackReady: boolean;
  networkSummary?: string | null;
  pipelineStatus?: string | null;
  completedSteps?: readonly string[];
  /** Safe non-path active InSAR project identifier (scrubbed and encoded in summary fields). */
  activeProjectId?: string | null;
  /** Real scientific velocity/coherence stats (encoded into existing v3 summary fields). */
  overviewMetrics?: InsarOverviewMetricsContextInput | null;
  /** Optional single-pair HyP3 D-InSAR summary encoded strictly into existing v3 summary fields. */
  dinsarPair?: InsarDinsarPairContextInput | null;
  resultMetrics?: Readonly<Record<string, unknown>> | null;
  /** Canonical correction verdict shown by the UI; never inferred from status. */
  modeQuality?: InsarModeQualityContextInput | null;

  /** Newest first; the builder keeps the first three for the wire snapshot. */
  recentErrors?: readonly InsarRecentErrorInput[];
}

export interface InsarLiveContextValidation {
  ok: boolean;
  errors: string[];
}

// ---------------------------------------------------------------------------
// Internal output shapes (closed, snake_case fields matching the contract).
// ---------------------------------------------------------------------------

interface InternalWorkflow {
  active_module: string;
  stage: string;
  stage_label: string;
}

interface InternalReadiness {
  earthdata_ready: boolean;
  earthdata_status: string;
  mintpy_ready: boolean;
  mintpy_version: string | null;
}

interface InternalCredits {
  remaining_credits: number | null;
  quota_limit: number | null;
  estimated_pending_cost: number;
  currency_unit: string;
}

interface InternalSamplePair {
  reference: string;
  secondary: string;
}

interface InternalStaged {
  scene_count: number;
  pair_count: number;
  multi_burst_pair_count: number;
  sample_pairs: InternalSamplePair[];
}

interface InternalRecentJob {
  job_id: string;
  job_type: string;
  status: string;
  deployment: string | null;
}

interface InternalCloudJobs {
  counts_by_status: Record<string, number>;
  recent_jobs: InternalRecentJob[];
}

interface InternalInversion {
  stack_ready: boolean;
  network_summary: string | null;
  pipeline_status: string;
  completed_steps: string[];
  result_metrics: AgentInsarResultMetrics | null;
}

interface InternalSnapshot {
  schema_version: number;
  captured_at: string;
  workflow?: InternalWorkflow;
  readiness?: InternalReadiness;
  credits?: InternalCredits;
  staged?: InternalStaged;
  cloud_jobs?: InternalCloudJobs;
  inversion?: InternalInversion;
  recent_errors?: string[];
  truncated?: boolean;
}

interface TrimFlags {
  truncated: boolean;
}

const STAGE_BY_MODULE: Record<string, string> = {
  "01": "pairing_submission",
  "02": "cloud_jobs_sync",
  "03": "stack_check",
  "04": "inversion_pipeline",
  "05": "results_publish",
};

/**
 * Strictly the 10 declared v3 schema keys on `AgentInsarResultMetrics`
 * (`#[serde(deny_unknown_fields)]` on the Rust desktop contract).
 * Never add undeclared keys here.
 */
const RESULT_METRIC_NUMBER_KEYS = [
  "rows",
  "cols",
  "epochs",
  "pairs",
  "steps_completed",
  "steps_total",
  "steps_failed",
] as const;
const RESULT_METRIC_STRING_KEYS = ["summary", "units", "stack"] as const;
export const ALLOWED_RESULT_METRIC_KEYS: ReadonlySet<string> = new Set<string>([
  ...RESULT_METRIC_NUMBER_KEYS,
  ...RESULT_METRIC_STRING_KEYS,
]);
const MODE_QUALITY_MAX_REASON_CODES = 3;
const MODE_QUALITY_REASON_CODE_MAX = 32;

/**
 * Builds the passive InSAR process snapshot from page state.
 *
 * Deterministic for the same input (including a pinned `capturedAt`). Any
 * field/list truncation — including per-field char caps — flips `truncated`.
 */
export function buildInsarLiveContextSnapshot(
  input: InsarLiveContextInput,
): AgentInsarLiveContextSnapshot {
  const flags: TrimFlags = { truncated: false };
  const capturedAt = normalizeTimestamp(input.capturedAt);
  const activeModule = text(input.activeModule, MANDATORY_FIELD_MAX.active_module, flags);
  const stage = text(
    input.stage ??
      (input.dinsarPair
        ? "dinsar_single_pair_analysis"
        : (STAGE_BY_MODULE[input.activeModule] ?? "unknown")),
    MANDATORY_FIELD_MAX.stage,
    flags,
  );
  const stageLabelText =
    input.stageLabel?.trim() ||
    (input.dinsarPair ? "Cloud HyP3 Single-Pair D-InSAR" : "");

  const snapshot: InternalSnapshot = {
    schema_version: INSAR_LIVE_CONTEXT_SCHEMA_VERSION,
    captured_at: capturedAt,
    workflow: {
      active_module: activeModule,
      stage,
      stage_label: text(stageLabelText, MANDATORY_FIELD_MAX.stage_label, flags),
    },
    readiness: {
      earthdata_ready: Boolean(input.earthdataReady),
      earthdata_status: text(
        input.earthdataStatus,
        MANDATORY_FIELD_MAX.earthdata_status,
        flags,
      ),
      mintpy_ready: Boolean(input.mintpyReady),
      mintpy_version: optionalText(
        input.mintpyVersion,
        MANDATORY_FIELD_MAX.mintpy_version,
        flags,
      ),
    },
    credits: {
      remaining_credits: numberOrNull(input.remainingCredits),
      quota_limit: numberOrNull(input.quotaLimit),
      estimated_pending_cost: numberOrNull(input.estimatedPendingCost) ?? 0,
      currency_unit: text(
        input.currencyUnit ?? "credits",
        MANDATORY_FIELD_MAX.currency_unit,
        flags,
      ),
    },
    staged: {
      scene_count: nonNegativeInt(input.sceneCount),
      pair_count: nonNegativeInt(input.pairCount),
      multi_burst_pair_count: nonNegativeInt(input.multiBurstPairCount),
      sample_pairs: buildSamplePairs(input.samplePairs, flags),
    },
    cloud_jobs: {
      counts_by_status: buildStatusCounts(input.countsByStatus, flags),
      recent_jobs: buildRecentJobs(input.recentJobs, flags),
    },
    inversion: {
      stack_ready: Boolean(input.stackReady),
      network_summary: buildNetworkSummary(
        input.networkSummary,
        input.activeProjectId,
        input.overviewMetrics,
        input.modeQuality,
        input.dinsarPair,
        flags,
      ),
      pipeline_status: text(
        input.pipelineStatus ?? "idle",
        MANDATORY_FIELD_MAX.pipeline_status,
        flags,
      ),
      completed_steps: buildCompletedSteps(input.completedSteps, flags),
      result_metrics: buildResultMetrics(
        input.resultMetrics,
        input.modeQuality,
        input.activeProjectId,
        input.overviewMetrics,
        input.dinsarPair,
        flags,
      ),
    },
    recent_errors: buildRecentErrors(input.recentErrors, flags),
    truncated: flags.truncated,
  };

  enforceMandatoryBudget(snapshot, flags);
  snapshot.truncated = flags.truncated;
  return finalize(snapshot);
}

/** Serializes a snapshot to its canonical JSON form. */
export function serializeInsarLiveContext(
  snapshot: AgentInsarLiveContextSnapshot,
): string {
  return JSON.stringify(snapshot);
}

/** UTF-8 byte length of the serialized snapshot (the budget measure). */
export function insarLiveContextByteLength(
  snapshot: AgentInsarLiveContextSnapshot,
): number {
  return utf8ByteLength(serializeInsarLiveContext(snapshot));
}

const FORBIDDEN_PATTERNS: ReadonlyArray<readonly [string, RegExp]> = [
  [
    "local absolute path",
    /(?:^|["'\s])(?:\/Users\/|\/home\/|\/Volumes\/|\/private\/|\/var\/|\/tmp\/|\/opt\/|\/mnt\/|\/root\/|\/etc\/|\/data\/)/,
  ],
  ["windows absolute path", /(?<![A-Za-z0-9])[A-Za-z]:[\\/][^\s"']*/],
  ["bearer token", /Bearer\s+(?!\[redacted\])/i],
  ["email address", /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/],
  ["prefixed secret", /\b(?:sk-|ghp_|gho_|ghu_|ghs_|ghr_|xoxb-|xoxp-|AKIA|AIza|glpat-)/],
  ["traceback", /Traceback \(most recent call last\)/],
  ["geometry payload", /"(?:geometry|geojson|footprint|coordinates)"\s*:/i],
];

/**
 * Defensive validation of a finished snapshot. Checks the required fields,
 * the closed shape, the byte budget and that no forbidden material leaked.
 * `recent_errors` is trimmable per contract, so it is not treated as mandatory.
 */
export function validateInsarLiveContextSnapshot(
  snapshot: AgentInsarLiveContextSnapshot,
): InsarLiveContextValidation {
  const errors: string[] = [];
  if (!snapshot || typeof snapshot !== "object") {
    return { ok: false, errors: ["snapshot must be an object"] };
  }

  if (
    !Number.isInteger(snapshot.schema_version) ||
    snapshot.schema_version < INSAR_LIVE_CONTEXT_SCHEMA_VERSION
  ) {
    errors.push("schema_version must be an integer >= 1");
  }
  if (typeof snapshot.captured_at !== "string" || snapshot.captured_at.trim() === "") {
    errors.push("captured_at must be a non-empty string");
  }

  for (const key of ["workflow", "readiness", "credits", "staged", "cloud_jobs", "inversion"]) {
    const value = (snapshot as Record<string, unknown>)[key];
    if (value !== undefined && value !== null) {
      if (typeof value !== "object" || Array.isArray(value)) {
        errors.push(`${key} must be an object or null`);
      }
    }
  }

  if (snapshot.recent_errors !== undefined) {
    if (!Array.isArray(snapshot.recent_errors)) {
      errors.push("recent_errors must be an array when present");
    } else {
      if (snapshot.recent_errors.length > INSAR_LIVE_CONTEXT_MAX_RECENT_ERRORS) {
        errors.push("recent_errors exceeds the 3 item cap");
      }
      for (const entry of snapshot.recent_errors) {
        if (typeof entry !== "string") {
          errors.push("recent_errors entries must be strings");
          break;
        }
        if (charLength(entry) > INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS) {
          errors.push("a recent_errors entry exceeds 240 characters");
          break;
        }
      }
    }
  }

  if (snapshot.inversion?.result_metrics) {
    for (const key of Object.keys(snapshot.inversion.result_metrics)) {
      if (!ALLOWED_RESULT_METRIC_KEYS.has(key)) {
        errors.push(`inversion.result_metrics contains undeclared v3 key: ${key}`);
      }
    }
  }

  const serialized = serializeInsarLiveContext(snapshot);
  if (utf8ByteLength(serialized) > INSAR_LIVE_CONTEXT_MAX_BYTES) {
    errors.push("serialized snapshot exceeds the 6KB budget");
  }
  for (const [name, pattern] of FORBIDDEN_PATTERNS) {
    if (pattern.test(serialized)) {
      errors.push(`snapshot leaks ${name}`);
    }
  }

  return { ok: errors.length === 0, errors };
}

// ---------------------------------------------------------------------------
// Field builders
// ---------------------------------------------------------------------------

function buildSamplePairs(
  pairs: readonly InsarSamplePairInput[] | undefined,
  flags: TrimFlags,
): InternalSamplePair[] {
  if (!pairs || pairs.length === 0) return [];
  if (pairs.length > INSAR_LIVE_CONTEXT_MAX_SAMPLE_PAIRS) flags.truncated = true;
  return pairs.slice(0, INSAR_LIVE_CONTEXT_MAX_SAMPLE_PAIRS).map((pair) => ({
    reference: text(pair.reference, SAMPLE_PAIR_ID_MAX, flags),
    secondary: text(pair.secondary, SAMPLE_PAIR_ID_MAX, flags),
  }));
}

function buildStatusCounts(
  counts: Readonly<Record<string, number>> | undefined,
  flags: TrimFlags,
): Record<string, number> {
  const out: Record<string, number> = {};
  if (!counts) return out;
  // Sort keys so serialization is deterministic regardless of insertion order.
  for (const key of Object.keys(counts).sort()) {
    const normalized = text(key, STATUS_KEY_MAX, flags);
    if (!normalized) continue;
    out[normalized] = nonNegativeInt(counts[key]);
  }
  return out;
}

function buildRecentJobs(
  jobs: readonly InsarCloudJobInput[] | undefined,
  flags: TrimFlags,
): InternalRecentJob[] {
  if (!jobs || jobs.length === 0) return [];
  if (jobs.length > INSAR_LIVE_CONTEXT_MAX_RECENT_JOBS) flags.truncated = true;
  return jobs.slice(0, INSAR_LIVE_CONTEXT_MAX_RECENT_JOBS).map((job) => ({
    job_id: text(job.jobId, JOB_FIELD_MAX, flags),
    job_type: text(job.jobType, JOB_FIELD_MAX, flags),
    status: text(job.status, JOB_FIELD_MAX, flags),
    deployment: optionalText(job.deployment, JOB_FIELD_MAX, flags),
  }));
}

function buildCompletedSteps(
  steps: readonly string[] | undefined,
  flags: TrimFlags,
): string[] {
  if (!steps || steps.length === 0) return [];
  if (steps.length > INSAR_LIVE_CONTEXT_MAX_COMPLETED_STEPS) flags.truncated = true;
  return steps
    .slice(0, INSAR_LIVE_CONTEXT_MAX_COMPLETED_STEPS)
    .map((step) => text(step, COMPLETED_STEP_MAX, flags));
}

function fmtMetricNum(val: number | null | undefined, digits = 2): string | null {
  if (typeof val !== "number" || !Number.isFinite(val)) return null;
  const fixed = val.toFixed(digits);
  return fixed.replace(/(\.\d*?[1-9])0+$/, "$1").replace(/\.0+$/, "");
}

function buildOverviewDigestParts(
  overview: InsarOverviewMetricsContextInput | null | undefined,
): string[] {
  if (!overview) return [];
  const parts: string[] = [];
  const minStr = fmtMetricNum(overview.min_mm_yr, 1);
  const maxStr = fmtMetricNum(overview.max_mm_yr, 1);
  const meanStr = fmtMetricNum(overview.mean_mm_yr, 1);
  const p98Str = fmtMetricNum(overview.p98_abs_mm_yr, 1);
  const madStr = fmtMetricNum(overview.sigma_mad_mm_yr, 1);
  const velSegs: string[] = [];
  if (minStr !== null && maxStr !== null) velSegs.push(`${minStr}..${maxStr}`);
  else if (minStr !== null) velSegs.push(`min=${minStr}`);
  else if (maxStr !== null) velSegs.push(`max=${maxStr}`);
  if (meanStr !== null) velSegs.push(`mean=${meanStr}`);
  if (p98Str !== null) velSegs.push(`p98=${p98Str}`);
  if (madStr !== null) velSegs.push(`mad=${madStr}`);
  if (velSegs.length > 0) parts.push(`vel=[${velSegs.join(",")}]mm/yr`);
  if (typeof overview.valid_pixels === "number" && Number.isFinite(overview.valid_pixels)) {
    parts.push(`valid_px=${Math.round(overview.valid_pixels)}`);
  }
  const cohStr = fmtMetricNum(overview.min_spatial_coh, 2);
  if (cohStr !== null) parts.push(`min_coh=${cohStr}`);
  return parts;
}

function buildModeQualityMetricParts(
  verdict: InsarModeQualityContextInput | null | undefined,
): string[] {
  const m = verdict?.metrics;
  if (!m) return [];
  const parts: string[] = [];
  const rmsNo = fmtMetricNum(m.stable_rms?.no_median_mm, 2);
  const rmsCorr = fmtMetricNum(m.stable_rms?.corrected_median_mm, 2);
  if (rmsNo !== null && rmsCorr !== null) {
    parts.push(`rms=${rmsNo}->${rmsCorr}mm`);
  }
  const demNo = fmtMetricNum(m.dem_correlation?.no, 2);
  const demCorr = fmtMetricNum(m.dem_correlation?.corrected, 2);
  if (demNo !== null && demCorr !== null) {
    parts.push(`dem_r=${demNo}->${demCorr}`);
  }
  const validRet = m.valid_pixels?.retention_ratio;
  if (typeof validRet === "number" && Number.isFinite(validRet)) {
    parts.push(`valid_ret=${(validRet * 100).toFixed(1)}%`);
  }
  const sigRet = m.high_signal_retention?.retention_ratio;
  if (typeof sigRet === "number" && Number.isFinite(sigRet)) {
    parts.push(`sig_ret=${(sigRet * 100).toFixed(1)}%`);
  }
  return parts;
}

function formatSafeProjectSegment(
  activeProjectId: string | null | undefined,
  flags: TrimFlags,
): string | null {
  if (typeof activeProjectId !== "string" || !activeProjectId.trim()) return null;
  const cleaned = text(activeProjectId, COMPLETED_STEP_MAX, flags);
  if (!cleaned) return null;
  return `proj=${cleaned}`;
}

function buildDinsarDigestParts(
  pair: InsarDinsarPairContextInput | null | undefined,
  flags: TrimFlags,
): string[] {
  if (!pair) return [];
  const parts: string[] = [];
  const refDate = pair.referenceDate?.trim();
  const secDate = pair.secondaryDate?.trim();
  if (refDate && secDate) {
    parts.push(`dinsar=${text(`${refDate}->${secDate}`, 32, flags)}`);
  } else if (pair.pairId?.trim()) {
    parts.push(`dinsar=${text(pair.pairId, 48, flags)}`);
  }
  if (pair.passDirection?.trim()) {
    parts.push(`pass=${text(pair.passDirection, 16, flags)}`);
  }
  const bperp = fmtMetricNum(pair.baselineM, 1);
  if (bperp !== null) parts.push(`bperp=${bperp}m`);
  const minStr = fmtMetricNum(pair.minMm, 1);
  const maxStr = fmtMetricNum(pair.maxMm, 1);
  if (minStr !== null && maxStr !== null) {
    parts.push(`los=${minStr}..${maxStr}mm`);
  }
  const coh = fmtMetricNum(pair.medianCoherence, 2);
  if (coh !== null) parts.push(`coh=${coh}`);
  if (typeof pair.validRatio === "number" && Number.isFinite(pair.validRatio)) {
    parts.push(`valid=${(pair.validRatio * 100).toFixed(1)}%`);
  }
  if (pair.wrappedSource?.trim()) {
    parts.push(`wrap=${text(pair.wrappedSource, 24, flags)}`);
  }
  const lat = fmtMetricNum(pair.referenceLat, 3);
  const lon = fmtMetricNum(pair.referenceLon, 3);
  if (lat !== null && lon !== null) {
    parts.push(`ref=${lat},${lon}`);
  }
  return parts;
}

function buildNetworkSummary(
  rawNetworkSummary: string | null | undefined,
  activeProjectId: string | null | undefined,
  overview: InsarOverviewMetricsContextInput | null | undefined,
  modeQuality: InsarModeQualityContextInput | null | undefined,
  dinsarPair: InsarDinsarPairContextInput | null | undefined,
  flags: TrimFlags,
): string | null {
  const digestParts: string[] = [];
  const projSeg = formatSafeProjectSegment(activeProjectId, flags);
  if (projSeg) digestParts.push(projSeg);
  digestParts.push(...buildDinsarDigestParts(dinsarPair, flags));
  digestParts.push(...buildOverviewDigestParts(overview));
  digestParts.push(...buildModeQualityMetricParts(modeQuality));
  const cleanedBase =
    rawNetworkSummary && rawNetworkSummary.trim()
      ? text(rawNetworkSummary, NETWORK_SUMMARY_MAX, flags)
      : "";
  if (digestParts.length === 0) {
    return cleanedBase || null;
  }
  const combined = cleanedBase
    ? `${digestParts.join("; ")}; ${cleanedBase}`
    : digestParts.join("; ");
  return text(combined, NETWORK_SUMMARY_MAX, flags) || null;
}

function buildResultMetrics(
  metrics: Readonly<Record<string, unknown>> | null | undefined,
  modeQuality: InsarModeQualityContextInput | null | undefined,
  activeProjectId: string | null | undefined,
  overview: InsarOverviewMetricsContextInput | null | undefined,
  dinsarPair: InsarDinsarPairContextInput | null | undefined,
  flags: TrimFlags,
): AgentInsarResultMetrics | null {
  const out: AgentInsarResultMetrics = {};
  if (metrics) {
    for (const key of RESULT_METRIC_NUMBER_KEYS) {
      if (!(key in metrics)) continue;
      const value = metrics[key];
      if (typeof value === "number" && Number.isFinite(value)) {
        out[key] = value;
      }
    }
    for (const key of RESULT_METRIC_STRING_KEYS) {
      if (!(key in metrics)) continue;
      const value = metrics[key];
      if (typeof value === "string") {
        const cleaned = text(value, INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS, flags);
        if (cleaned) out[key] = cleaned;
      }
    }
  }
  if (dinsarPair) {
    if (out.pairs === undefined) out.pairs = 1;
    if (out.epochs === undefined) out.epochs = 2;
    if (out.units === undefined) out.units = "mm";
  }
  const existingSummary = typeof out.summary === "string" && out.summary ? out.summary : null;
  if (modeQuality) {
    // Keep the complete canonical identity inside the existing whitelisted
    // summary field, appending resultMeta and compact numeric metrics only
    // when they fit within the 240-char cap without clipping the verdict.
    let combined = formatModeQualitySummary(modeQuality, flags);
    const extraParts: string[] = [];
    if (existingSummary) extraParts.push(existingSummary);
    extraParts.push(...buildModeQualityMetricParts(modeQuality));
    for (const part of extraParts) {
      const candidate = `${combined};${part}`;
      if (charLength(candidate) <= INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS) {
        combined = candidate;
      }
    }
    out.summary = text(combined, INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS, flags);
  } else {
    const digestParts: string[] = [];
    const projSeg = formatSafeProjectSegment(activeProjectId, flags);
    if (projSeg) digestParts.push(projSeg);
    if (existingSummary) digestParts.push(existingSummary);
    digestParts.push(...buildDinsarDigestParts(dinsarPair, flags));
    digestParts.push(...buildOverviewDigestParts(overview));
    if (digestParts.length > 0) {
      out.summary = text(digestParts.join("; "), INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS, flags);
    }
  }
  return Object.keys(out).length > 0 ? out : null;
}

function formatModeQualitySummary(
  verdict: InsarModeQualityContextInput,
  flags: TrimFlags,
): string {
  const status = text(verdict.status, 16, flags) || "UNKNOWN";
  const baseMode = text(verdict.base_mode, 32, flags) || "unknown";
  const correctedMode = text(verdict.corrected_mode, 32, flags) || "unknown";
  const verdictId = text(verdict.verdict_id, 64, flags) || "unknown";
  const reasonCodes: string[] = [];
  for (const reason of verdict.reasons ?? []) {
    if (reasonCodes.length >= MODE_QUALITY_MAX_REASON_CODES) {
      flags.truncated = true;
      break;
    }
    const code = text(reason.code, MODE_QUALITY_REASON_CODE_MAX, flags);
    if (code && !reasonCodes.includes(code)) reasonCodes.push(code);
  }
  return text(
    [
      `mode_quality=${status}`,
      `base_mode=${baseMode}`,
      `corrected_mode=${correctedMode}`,
      `verdict_id=${verdictId}`,
      `reason_codes=${reasonCodes.join(",") || "none"}`,
    ].join(";"),
    INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS,
    flags,
  );
}

/**
 * Encodes each structured diagnostic into one bounded string for the wire
 * `recent_errors: string[]` field. Input is newest first and the first three
 * are retained, so consumers can treat index 0 as the latest issue. Identity
 * (`module`, `error_code`, `occurred_at`) is preserved; an unknown time stays
 * `unknown` and never borrows the snapshot's `captured_at`.
 */
function buildRecentErrors(
  errors: readonly InsarRecentErrorInput[] | undefined,
  flags: TrimFlags,
): string[] {
  if (!errors || errors.length === 0) return [];
  if (errors.length > INSAR_LIVE_CONTEXT_MAX_RECENT_ERRORS) flags.truncated = true;
  const out: string[] = [];
  for (const error of errors) {
    if (out.length >= INSAR_LIVE_CONTEXT_MAX_RECENT_ERRORS) break;
    const message = text(error.message, INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS, flags);
    if (!message) continue;
    const module = error.module ? text(error.module, STATUS_KEY_MAX, flags) : "unknown";
    const code = error.errorCode ? text(error.errorCode, COMPLETED_STEP_MAX, flags) : "unknown";
    const occurredAt = error.occurredAt
      ? text(error.occurredAt, COMPLETED_STEP_MAX, flags)
      : "unknown";
    const prefix = `[${module}/${code}] `;
    const suffix = ` @${occurredAt}`;
    const room = Math.max(
      0,
      INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS - charLength(prefix) - charLength(suffix),
    );
    // The message is often already <=240 on its own but still has to be cut to
    // make room for the source/time prefix and suffix; that cut must flip the
    // truncated flag too (e.g. a 230-char diagnostic shrinks to 211 chars).
    if (charLength(message) > room) flags.truncated = true;
    const summarized = takeChars(message, room) + suffix;
    const entry = prefix + summarized;
    const boundedEntry = takeChars(entry, INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS);
    if (charLength(boundedEntry) < charLength(entry)) flags.truncated = true;
    out.push(boundedEntry);
  }
  return out;
}

// ---------------------------------------------------------------------------
// Budget enforcement and final validation
// ---------------------------------------------------------------------------

function mandatorySubset(snapshot: InternalSnapshot): Record<string, unknown> {
  return {
    schema_version: snapshot.schema_version,
    captured_at: snapshot.captured_at,
    workflow: snapshot.workflow,
    readiness: snapshot.readiness,
    credits: snapshot.credits,
    pipeline_status: snapshot.inversion?.pipeline_status,
  };
}

/** Allocates a byte budget to the mandatory core, shrinking it when needed. */
function enforceMandatoryBudget(snapshot: InternalSnapshot, flags: TrimFlags): void {
  const bytes = () => utf8ByteLength(JSON.stringify(mandatorySubset(snapshot)));
  if (bytes() <= MANDATORY_MAX_BYTES) return;
  for (const limit of [32, 16]) {
    if (snapshot.workflow) {
      snapshot.workflow.stage = takeChars(snapshot.workflow.stage, limit);
      snapshot.workflow.stage_label = takeChars(snapshot.workflow.stage_label, limit);
    }
    if (snapshot.readiness) {
      snapshot.readiness.earthdata_status = takeChars(
        snapshot.readiness.earthdata_status,
        Math.min(limit, MANDATORY_FIELD_MAX.earthdata_status),
      );
      snapshot.readiness.mintpy_version = snapshot.readiness.mintpy_version
        ? takeChars(snapshot.readiness.mintpy_version, limit)
        : null;
    }
    if (snapshot.inversion) {
      snapshot.inversion.pipeline_status = takeChars(
        snapshot.inversion.pipeline_status,
        Math.min(limit, MANDATORY_FIELD_MAX.pipeline_status),
      );
    }
    flags.truncated = true;
    if (bytes() <= MANDATORY_MAX_BYTES) return;
  }
}

function finalize(snapshot: InternalSnapshot): AgentInsarLiveContextSnapshot {
  enforceBudget(snapshot);
  let contract = asContract(snapshot);
  let validation = validateInsarLiveContextSnapshot(contract);
  if (!validation.ok) {
    emergencyTrim(snapshot);
    snapshot.truncated = true;
    contract = asContract(snapshot);
    validation = validateInsarLiveContextSnapshot(contract);
  }
  if (!validation.ok) {
    // Reject unsafe or oversized content: keep only a guaranteed-safe core.
    return {
      schema_version: INSAR_LIVE_CONTEXT_SCHEMA_VERSION,
      captured_at: /^[0-9A-Za-z:.+\-]+$/.test(snapshot.captured_at)
        ? snapshot.captured_at
        : "unknown",
      recent_errors: [],
      truncated: true,
    };
  }
  return contract;
}

function enforceBudget(snapshot: InternalSnapshot): void {
  if (fits(snapshot)) return;

  // 1. Shrink optional bulk (lowest value first).
  for (const field of ["cloud_jobs", "staged", "recent_errors"] as const) {
    shrinkOptionalField(snapshot, field);
    snapshot.truncated = true;
    if (fits(snapshot)) return;
  }

  // 2. Drop optional bulk entirely.
  for (const field of ["cloud_jobs", "staged", "recent_errors"] as const) {
    delete snapshot[field];
    snapshot.truncated = true;
    if (fits(snapshot)) return;
  }

  // 3. Reduce inversion to its mandatory pipeline_status plus tiny stack flag.
  if (snapshot.inversion) {
    snapshot.inversion = {
      stack_ready: snapshot.inversion.stack_ready,
      network_summary: null,
      pipeline_status: snapshot.inversion.pipeline_status,
      completed_steps: [],
      result_metrics: null,
    };
    snapshot.truncated = true;
    if (fits(snapshot)) return;
  }

  // 4. Last resort: further shrink mandatory strings.
  emergencyTrim(snapshot);
  snapshot.truncated = true;
}

function fits(snapshot: InternalSnapshot): boolean {
  return utf8ByteLength(JSON.stringify(snapshot)) <= INSAR_LIVE_CONTEXT_MAX_BYTES;
}

function shrinkOptionalField(
  snapshot: InternalSnapshot,
  field: "cloud_jobs" | "staged" | "recent_errors",
): void {
  switch (field) {
    case "cloud_jobs": {
      if (snapshot.cloud_jobs) {
        const jobs = snapshot.cloud_jobs.recent_jobs;
        snapshot.cloud_jobs.recent_jobs = jobs.slice(
          0,
          Math.max(0, Math.floor(jobs.length / 2)),
        );
      }
      break;
    }
    case "staged": {
      if (snapshot.staged) {
        const pairs = snapshot.staged.sample_pairs;
        snapshot.staged.sample_pairs = pairs.slice(
          0,
          Math.max(1, Math.floor(pairs.length / 2)),
        );
      }
      break;
    }
    case "recent_errors": {
      if (snapshot.recent_errors) {
        snapshot.recent_errors = snapshot.recent_errors.slice(
          0,
          Math.max(0, Math.floor(snapshot.recent_errors.length / 2)),
        );
      }
      break;
    }
  }
}

function emergencyTrim(snapshot: InternalSnapshot): void {
  if (snapshot.workflow) {
    snapshot.workflow.active_module = takeChars(snapshot.workflow.active_module, 8);
    snapshot.workflow.stage = takeChars(snapshot.workflow.stage, 32);
    snapshot.workflow.stage_label = takeChars(snapshot.workflow.stage_label, 48);
  }
  if (snapshot.readiness) {
    snapshot.readiness.earthdata_status = takeChars(snapshot.readiness.earthdata_status, 24);
    snapshot.readiness.mintpy_version = snapshot.readiness.mintpy_version
      ? takeChars(snapshot.readiness.mintpy_version, 32)
      : null;
  }
  if (snapshot.credits) {
    snapshot.credits.currency_unit = takeChars(snapshot.credits.currency_unit, 12);
  }
  if (snapshot.inversion) {
    snapshot.inversion = {
      stack_ready: snapshot.inversion.stack_ready,
      network_summary: null,
      pipeline_status: takeChars(snapshot.inversion.pipeline_status, 32),
      completed_steps: [],
      result_metrics: null,
    };
  }
  delete snapshot.cloud_jobs;
  delete snapshot.staged;
  snapshot.recent_errors = (snapshot.recent_errors ?? [])
    .slice(0, 1)
    .map((entry) => takeChars(entry, 80));
  snapshot.truncated = true;
}

function asContract(snapshot: InternalSnapshot): AgentInsarLiveContextSnapshot {
  return snapshot;
}

// ---------------------------------------------------------------------------
// Redaction primitives (mirror of the backend's desktop-side scrubbing)
// ---------------------------------------------------------------------------

/** Scrubs a single free-text value and caps it to `maxChars` characters. */
export function sanitizeInsarLiveContextText(
  value: string,
  maxChars: number = INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS,
): string {
  return sanitizeText(value, maxChars, { truncated: false });
}

function text(
  value: string | null | undefined,
  maxChars: number,
  flags: TrimFlags,
): string {
  if (value === null || value === undefined) return "";
  return sanitizeText(String(value), maxChars, flags);
}

function optionalText(
  value: string | null | undefined,
  maxChars: number,
  flags: TrimFlags,
): string | null {
  if (value === null || value === undefined) return null;
  const cleaned = sanitizeText(String(value), maxChars, flags);
  return cleaned.length > 0 ? cleaned : null;
}

function normalizeTimestamp(value: string | undefined): string {
  const cleaned = value === undefined ? "" : sanitizeText(String(value), 64, { truncated: false });
  return cleaned.length > 0 ? cleaned : new Date().toISOString();
}

function sanitizeText(raw: string, maxChars: number, flags: TrimFlags): string {
  let out = raw;
  out = maskBearerTokens(out);
  out = maskCookieHeaders(out);
  out = maskAuthorizationHeaders(out);
  out = maskInlineSecrets(out);
  out = maskPrefixedSecrets(out);
  out = maskUrlQueries(out);
  out = maskEmails(out);
  out = maskLocalPaths(out);
  return capText(out, maxChars, flags);
}

function charLength(value: string): number {
  return Array.from(value).length;
}

function takeChars(value: string, limit: number): string {
  if (limit <= 0) return "";
  const chars = Array.from(value);
  if (chars.length <= limit) return value;
  return chars.slice(0, limit).join("");
}

function utf8ByteLength(value: string): number {
  return new TextEncoder().encode(value).length;
}

function numberOrNull(value: number | null | undefined): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function nonNegativeInt(value: number | null | undefined): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return 0;
  return Math.max(0, Math.trunc(value));
}

function tokenDelimiters(ch: string): boolean {
  return /\s/.test(ch) || "\"'`<>,;)]}".includes(ch);
}

function decodeKey(key: string): string {
  try {
    return decodeURIComponent(key);
  } catch {
    return key;
  }
}

function maskBearerTokens(input: string): string {
  // Handles any amount of whitespace after the scheme word.
  return input.replace(
    /\bbearer\s+("[^"]*"|'[^']*'|[^\s"',;)]+)/gi,
    `Bearer ${REDACTED}`,
  );
}

function maskCookieHeaders(input: string): string {
  // Cookies carry several `a=b; c=d` segments; redact the whole header value.
  return input.replace(/\b(set-)?cookie\s*[:=][^\r\n]*/gi, `Cookie=${REDACTED}`);
}

function maskAuthorizationHeaders(input: string): string {
  return input.replace(/\bauthorization\s*[:=][^\r\n]*/gi, `Authorization=${REDACTED}`);
}

const INLINE_SECRET_KEY_PATTERN =
  "token|secret|password|passwd|api[_-]?key|apikey|access[_-]?key|private[_-]?key|authorization|cookie|bearer|signature|session[_-]?key";
// Matches bare, single-quoted and JSON-quoted `key: value` / `key=value` pairs.
const INLINE_SECRET_RE = new RegExp(
  `(["']?)(${INLINE_SECRET_KEY_PATTERN})(\\1)\\s*[:=]\\s*("[^"]*"|'[^']*'|[^\\s"',;)]+)`,
  "gi",
);

function maskInlineSecrets(input: string): string {
  const withPlain = input.replace(
    /(["']?)([A-Za-z0-9_%.-]{2,64})\1\s*[:=]\s*("[^"]*"|'[^']*'|[^\s"',;)]+)/g,
    (match, quote: string, key: string) => {
      const normalized = decodeKey(key);
      if (!isSensitiveKey(normalized)) return match;
      return `${quote}${key}${quote}=${REDACTED}`;
    },
  );
  return withPlain.replace(INLINE_SECRET_RE, (_match, quote: string, key: string) => {
    return `${quote}${key}${quote}=${REDACTED}`;
  });
}

const SECRET_PREFIXES = [
  "sk-",
  "ghp_",
  "gho_",
  "ghu_",
  "ghs_",
  "ghr_",
  "xoxb-",
  "xoxp-",
  "AKIA",
  "AIza",
  "glpat-",
];

function maskPrefixedSecrets(input: string): string {
  let out = "";
  let rest = input;
  for (;;) {
    let position = -1;
    for (const prefix of SECRET_PREFIXES) {
      const found = rest.indexOf(prefix);
      if (found >= 0 && (position < 0 || found < position)) {
        position = found;
      }
    }
    if (position < 0) {
      out += rest;
      break;
    }
    out += rest.slice(0, position);
    out += REDACTED;
    const tail = rest.slice(position);
    let end = tail.length;
    for (let i = 0; i < tail.length; i += 1) {
      if (tokenDelimiters(tail[i])) {
        end = i;
        break;
      }
    }
    rest = tail.slice(end);
  }
  return out;
}

const SENSITIVE_KEY_NEEDLES = [
  "token",
  "secret",
  "password",
  "passwd",
  "authorization",
  "cookie",
  "api_key",
  "apikey",
  "access_key",
  "private_key",
  "credential",
  "bearer",
  "email",
  "signature",
  "session_key",
  "account_id",
  "account_name",
];

function isSensitiveKey(key: string): boolean {
  const normalized = key
    .split("")
    .map((ch) => (/[A-Za-z0-9]/.test(ch) ? ch.toLowerCase() : "_"))
    .join("");
  return (
    SENSITIVE_KEY_NEEDLES.some((needle) => normalized.includes(needle)) ||
    normalized === "key" ||
    normalized === "sig" ||
    normalized === "code"
  );
}

function maskUrlQueries(input: string): string {
  let out = "";
  let cursor = 0;
  while (cursor < input.length) {
    const relative = input.slice(cursor).indexOf("http");
    if (relative < 0) {
      out += input.slice(cursor);
      break;
    }
    const start = cursor + relative;
    const rest = input.slice(start);
    if (!(rest.startsWith("http://") || rest.startsWith("https://"))) {
      out += input.slice(cursor, start + 4);
      cursor = start + 4;
      continue;
    }
    let end = input.length;
    for (let i = start; i < input.length; i += 1) {
      const ch = input[i];
      if (/\s/.test(ch) || "\"'`<>)".includes(ch)) {
        end = i;
        break;
      }
    }
    out += input.slice(cursor, start);
    out += scrubUrlQuery(input.slice(start, end));
    cursor = end;
  }
  return out;
}

function scrubUrlQuery(url: string): string {
  const question = url.indexOf("?");
  if (question < 0) return url;
  const base = url.slice(0, question);
  let query = url.slice(question + 1);
  let fragment = "";
  const hash = query.indexOf("#");
  if (hash >= 0) {
    fragment = query.slice(hash);
    query = query.slice(0, hash);
  }
  const kept: string[] = [];
  let dropped = false;
  for (const pair of query.split("&")) {
    if (pair === "") continue;
    const eq = pair.indexOf("=");
    const rawKey = pair.split("=")[0];
    const decodedKey = decodeKey(rawKey);
    let looksSecret = false;
    if (eq >= 0) {
      const rawValue = pair.slice(eq + 1);
      const decodedValue = decodeKey(rawValue);
      looksSecret =
        isSensitiveKey(decodedKey) ||
        isSensitiveKey(rawKey) ||
        (decodedValue.length >= 32 && /^[A-Za-z0-9_]+$/.test(decodedValue));
    }
    if (looksSecret) {
      dropped = true;
    } else {
      kept.push(pair);
    }
  }
  if (!dropped) return url;
  if (kept.length === 0) return `${base}${fragment}`;
  return `${base}?${kept.join("&")}${fragment}`;
}

function maskEmails(input: string): string {
  let out = "";
  let cursor = 0;
  while (cursor < input.length) {
    const relative = input.slice(cursor).indexOf("@");
    if (relative < 0) {
      out += input.slice(cursor);
      break;
    }
    const at = cursor + relative;
    let localStart = 0;
    for (let i = at - 1; i >= 0; i -= 1) {
      const ch = input[i];
      if (/\s/.test(ch) || "\"'`<>,;:()[]{}".includes(ch) || ch === "=") {
        localStart = i + 1;
        break;
      }
    }
    const local = input.slice(localStart, at);
    let domainEnd = input.length;
    for (let i = at + 1; i < input.length; i += 1) {
      const ch = input[i];
      if (/\s/.test(ch) || "\"'`<>,;:()[]{}".includes(ch) || ch === "/" || ch === "?") {
        domainEnd = i;
        break;
      }
    }
    const domainRaw = input.slice(at + 1, domainEnd);
    // A trailing dot (`owner@example.test.`) is still a real address.
    const domain = domainRaw.replace(/\.+$/, "");
    const labels = domain.split(".");
    const plausible =
      /[A-Za-z0-9_.+]/.test(local) &&
      !local.includes("@") &&
      labels.length >= 2 &&
      labels.every((label) => label.length > 0 && /^[A-Za-z0-9-]+$/.test(label));
    if (plausible) {
      out += input.slice(cursor, localStart);
      out += EMAIL_PLACEHOLDER;
      cursor = domainEnd;
    } else {
      out += input.slice(cursor, at + 1);
      cursor = at + 1;
    }
  }
  return out;
}

function maskLocalPaths(input: string): string {
  let out = input;
  // 1. Quoted absolute paths, including ones that contain spaces.
  out = out.replace(
    /(["'])((?:[A-Za-z]:[\\/]|\\\\|\/)[^"'\n]*)\1/g,
    (_match, quote: string) => `${quote}${LOCAL_PATH_PLACEHOLDER}${quote}`,
  );
  // 2. Windows drive and UNC paths (unquoted). The drive letter must not be
  // preceded by another letter, so `https:` is never mistaken for a drive.
  out = out.replace(
    /(?<![A-Za-z0-9])(?:[A-Za-z]:[\\/][^\s"'`<>|]*|\\\\[^\s"'`<>|]+)/g,
    LOCAL_PATH_PLACEHOLDER,
  );
  // 3. POSIX absolute paths with at least two segments (not inside a URL).
  out = out.replace(
    /(?<![\w:/])(?:\/[A-Za-z0-9._-]+){2,}\/?/g,
    LOCAL_PATH_PLACEHOLDER,
  );
  // 4. POSIX single-segment path that clearly is a file.
  out = out.replace(
    /(?<![\w:/])\/[A-Za-z0-9._-]+\.[A-Za-z0-9]{1,8}\b/g,
    LOCAL_PATH_PLACEHOLDER,
  );
  // 5. Home-relative paths.
  out = out.replace(/(?<![\w:/])~\/[^\s"'`<>]*/g, LOCAL_PATH_PLACEHOLDER);
  return out;
}

function looksLikeTraceback(value: string): boolean {
  return (
    value.includes("Traceback (most recent call last)") ||
    value.toLowerCase().includes("stack backtrace") ||
    (value.includes('\n  File "') && charLength(value) > 400)
  );
}

function capText(value: string, maxChars: number, flags: TrimFlags): string {
  let out = value;
  if (looksLikeTraceback(out)) {
    // A traceback is residue the model cannot act on. Keep only a short,
    // path-free marker so no frame lines or `File "..."` headers survive.
    flags.truncated = true;
    out = TRACEBACK_PLACEHOLDER;
  }
  if (charLength(out) > maxChars) {
    flags.truncated = true;
    const room = Math.max(0, maxChars - GENERIC_TRUNCATION_PLACEHOLDER.length);
    out = takeChars(out, room) + GENERIC_TRUNCATION_PLACEHOLDER;
  }
  return out;
}
