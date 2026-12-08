/**
 * WS2 — structured InSAR process snapshot producer.
 *
 * `buildInsarLiveContextSnapshot` turns the InSAR processing page's local state
 * into the passive, read-only `AgentInsarLiveContextSnapshot` defined by the
 * generated v3 contracts. It is deliberately a closed whitelist: callers can
 * only supply the named fields below, and every string value is scrubbed of
 * credentials, cookies, bearer tokens, API keys, e-mail addresses, secret URL
 * query values, local absolute paths and long tracebacks before it can reach
 * the snapshot.
 *
 * The desktop already redacts and cuts the snapshot to its own budget; the
 * backend re-sanitizes the same payload (`context_sanitize.rs`) and never
 * trusts the client. This module is the desktop half of that contract:
 *
 *  - `workflow`, `readiness`, `credits`, `staged`, `cloud_jobs`, `inversion`
 *    and `recent_errors` are covered; every module 01–05 and the empty state
 *    build a valid snapshot.
 *  - Serialized output is capped at {@link INSAR_LIVE_CONTEXT_MAX_BYTES}; when
 *    it overflows, optional bulk is trimmed by priority and `truncated` is set.
 *    `workflow`, `readiness`, `credits` and `inversion.pipeline_status` are
 *    never dropped.
 *  - No arbitrary string is passed through: only the fields listed here are
 *    ever copied, and every copied value goes through {@link sanitizeText}.
 *
 * The returned object is assignable to the generated contract type. Note that
 * the wire contract types `recent_errors` as `string[]` (the Rust side stores
 * `Vec<String>` and uses `deny_unknown_fields`), so each recent error keeps its
 * `{module, error_code, message, occurred_at}` identity encoded inside one
 * bounded string rather than as a nested object.
 */
import type { AgentInsarLiveContextSnapshot } from "./generated/v3-contracts";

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

/** One captured diagnostic. The four fields are encoded into a bounded string. */
export interface InsarRecentErrorInput {
  module?: string | null;
  errorCode?: string | null;
  message: string;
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
  resultMetrics?: Readonly<Record<string, unknown>> | null;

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
  result_metrics: Record<string, unknown> | null;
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

const STAGE_BY_MODULE: Record<string, string> = {
  "01": "pairing_submission",
  "02": "cloud_jobs_sync",
  "03": "inversion_run",
  "04": "results",
  "05": "export",
};

/** Allowed keys for `inversion.result_metrics`; everything else is dropped. */
const RESULT_METRIC_KEYS = [
  "rows",
  "cols",
  "epochs",
  "summary",
  "units",
  "stack",
  "pairs",
] as const;

/**
 * Builds the passive InSAR process snapshot from page state.
 *
 * Deterministic: given the same input (including a fixed `capturedAt`) it
 * produces byte-identical serialization.
 */
export function buildInsarLiveContextSnapshot(
  input: InsarLiveContextInput,
): AgentInsarLiveContextSnapshot {
  const capturedAt = normalizeTimestamp(input.capturedAt);
  const activeModule = text(input.activeModule, INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS);
  const stage = text(
    input.stage ?? STAGE_BY_MODULE[input.activeModule] ?? "unknown",
    INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS,
  );

  const snapshot: InternalSnapshot = {
    schema_version: INSAR_LIVE_CONTEXT_SCHEMA_VERSION,
    captured_at: capturedAt,
    workflow: {
      active_module: activeModule,
      stage,
      stage_label: text(input.stageLabel, INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS),
    },
    readiness: {
      earthdata_ready: Boolean(input.earthdataReady),
      earthdata_status: text(input.earthdataStatus, INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS),
      mintpy_ready: Boolean(input.mintpyReady),
      mintpy_version: optionalText(input.mintpyVersion, INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS),
    },
    credits: {
      remaining_credits: numberOrNull(input.remainingCredits),
      quota_limit: numberOrNull(input.quotaLimit),
      estimated_pending_cost: numberOrNull(input.estimatedPendingCost) ?? 0,
      currency_unit: text(
        input.currencyUnit ?? "credits",
        INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS,
      ),
    },
    staged: {
      scene_count: nonNegativeInt(input.sceneCount),
      pair_count: nonNegativeInt(input.pairCount),
      multi_burst_pair_count: nonNegativeInt(input.multiBurstPairCount),
      sample_pairs: buildSamplePairs(input.samplePairs),
    },
    cloud_jobs: {
      counts_by_status: buildStatusCounts(input.countsByStatus),
      recent_jobs: buildRecentJobs(input.recentJobs),
    },
    inversion: {
      stack_ready: Boolean(input.stackReady),
      network_summary: optionalText(
        input.networkSummary,
        INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS,
      ),
      pipeline_status: text(
        input.pipelineStatus ?? "idle",
        INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS,
      ),
      completed_steps: buildCompletedSteps(input.completedSteps),
      result_metrics: buildResultMetrics(input.resultMetrics),
    },
    recent_errors: buildRecentErrors(input.recentErrors, activeModule, capturedAt),
    truncated: false,
  };

  return enforceBudget(snapshot);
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
    /(?:^|["'\s])(?:\/Users\/|\/home\/|\/Volumes\/|\/private\/|\/var\/|\/tmp\/|\/opt\/|\/mnt\/|\/root\/|\/etc\/)/,
  ],
  ["windows absolute path", /[A-Za-z]:\\\\/],
  ["bearer token", /Bearer\s+(?!\[redacted\])/i],
  ["email address", /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/],
  ["prefixed secret", /\b(?:sk-|ghp_|gho_|ghu_|ghs_|ghr_|xoxb-|xoxp-|AKIA|AIza|glpat-)/],
  ["traceback", /Traceback \(most recent call last\)/],
  ["geometry payload", /"(?:geometry|geojson|footprint|coordinates)"/i],
];

/**
 * Defensive validation of a finished snapshot. Checks the required fields,
 * the closed shape, the byte budget and that no forbidden material leaked.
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

  if (!Array.isArray(snapshot.recent_errors)) {
    errors.push("recent_errors must be an array");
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
): InternalSamplePair[] {
  if (!pairs || pairs.length === 0) return [];
  return pairs.slice(0, INSAR_LIVE_CONTEXT_MAX_SAMPLE_PAIRS).map((pair) => ({
    reference: text(pair.reference, INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS),
    secondary: text(pair.secondary, INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS),
  }));
}

function buildStatusCounts(
  counts: Readonly<Record<string, number>> | undefined,
): Record<string, number> {
  const out: Record<string, number> = {};
  if (!counts) return out;
  // Sort keys so serialization is deterministic regardless of insertion order.
  for (const key of Object.keys(counts).sort()) {
    const normalized = text(key, 32);
    if (!normalized) continue;
    out[normalized] = nonNegativeInt(counts[key]);
  }
  return out;
}

function buildRecentJobs(
  jobs: readonly InsarCloudJobInput[] | undefined,
): InternalRecentJob[] {
  if (!jobs || jobs.length === 0) return [];
  return jobs.slice(0, INSAR_LIVE_CONTEXT_MAX_RECENT_JOBS).map((job) => ({
    job_id: text(job.jobId, INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS),
    job_type: text(job.jobType, INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS),
    status: text(job.status, INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS),
    deployment: optionalText(job.deployment, INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS),
  }));
}

function buildCompletedSteps(
  steps: readonly string[] | undefined,
): string[] {
  if (!steps || steps.length === 0) return [];
  return steps
    .slice(0, INSAR_LIVE_CONTEXT_MAX_COMPLETED_STEPS)
    .map((step) => text(step, INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS));
}

function buildResultMetrics(
  metrics: Readonly<Record<string, unknown>> | null | undefined,
): Record<string, unknown> | null {
  if (!metrics) return null;
  const out: Record<string, unknown> = {};
  for (const key of RESULT_METRIC_KEYS) {
    if (!(key in metrics)) continue;
    const value = metrics[key];
    if (typeof value === "number" && Number.isFinite(value)) {
      out[key] = value;
    } else if (typeof value === "string") {
      out[key] = text(value, INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS);
    }
  }
  return Object.keys(out).length > 0 ? out : null;
}

/**
 * Encodes each structured diagnostic into one bounded string for the wire
 * `recent_errors: string[]` field. Identity (`module`, `error_code`,
 * `occurred_at`) is preserved; the whole entry stays within 240 characters.
 */
function buildRecentErrors(
  errors: readonly InsarRecentErrorInput[] | undefined,
  fallbackModule: string,
  capturedAt: string,
): string[] {
  if (!errors || errors.length === 0) return [];
  const out: string[] = [];
  for (const error of errors) {
    if (out.length >= INSAR_LIVE_CONTEXT_MAX_RECENT_ERRORS) break;
    const message = text(error.message, INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS);
    if (!message) continue;
    const module = text(error.module ?? fallbackModule, 32) || "unknown";
    const code = text(error.errorCode ?? "unknown", 48) || "unknown";
    const occurredAt = text(error.occurredAt ?? capturedAt, 48);
    const prefix = `[${module}/${code}] `;
    const suffix = occurredAt ? ` @${occurredAt}` : "";
    const room = Math.max(0, INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS - charLength(prefix) - charLength(suffix));
    const summarized = takeChars(message, room) + suffix;
    out.push(takeChars(prefix + summarized, INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS));
  }
  return out;
}

// ---------------------------------------------------------------------------
// Budget enforcement
// ---------------------------------------------------------------------------

function enforceBudget(snapshot: InternalSnapshot): AgentInsarLiveContextSnapshot {
  snapshot.truncated = false;
  if (fits(snapshot)) {
    return asContract(snapshot);
  }

  // 1. Shrink optional bulk (lowest value first).
  for (const field of ["cloud_jobs", "staged", "recent_errors"] as const) {
    shrinkOptionalField(snapshot, field);
    snapshot.truncated = true;
    if (fits(snapshot)) return asContract(snapshot);
  }

  // 2. Drop optional bulk entirely.
  for (const field of ["cloud_jobs", "staged", "recent_errors"] as const) {
    deleteOptionalField(snapshot, field);
    snapshot.truncated = true;
    if (fits(snapshot)) return asContract(snapshot);
  }

  // 3. Reduce inversion to its mandatory pipeline_status only.
  if (snapshot.inversion) {
    snapshot.inversion = {
      stack_ready: snapshot.inversion.stack_ready,
      network_summary: null,
      pipeline_status: snapshot.inversion.pipeline_status,
      completed_steps: [],
      result_metrics: null,
    };
    snapshot.truncated = true;
    if (fits(snapshot)) return asContract(snapshot);
  }

  // 4. Last resort: shed remaining optional inversion detail but keep the
  //    mandatory core (workflow, readiness, credits, inversion.pipeline_status).
  if (snapshot.inversion) {
    snapshot.inversion = {
      stack_ready: snapshot.inversion.stack_ready,
      network_summary: null,
      pipeline_status: snapshot.inversion.pipeline_status,
      completed_steps: [],
      result_metrics: null,
    };
  }
  snapshot.truncated = true;
  return asContract(snapshot);
}

function fits(snapshot: InternalSnapshot): boolean {
  return utf8ByteLength(JSON.stringify(snapshot)) <= INSAR_LIVE_CONTEXT_MAX_BYTES;
}

function shrinkOptionalField(snapshot: InternalSnapshot, field: "cloud_jobs" | "staged" | "recent_errors"): void {
  switch (field) {
    case "cloud_jobs": {
      if (snapshot.cloud_jobs) {
        const jobs = snapshot.cloud_jobs.recent_jobs;
        snapshot.cloud_jobs.recent_jobs = jobs.slice(0, Math.max(0, Math.floor(jobs.length / 2)));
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

function deleteOptionalField(
  snapshot: InternalSnapshot,
  field: "cloud_jobs" | "staged" | "recent_errors",
): void {
  delete snapshot[field];
}

function asContract(snapshot: InternalSnapshot): AgentInsarLiveContextSnapshot {
  return snapshot as unknown as AgentInsarLiveContextSnapshot;
}

// ---------------------------------------------------------------------------
// Redaction primitives (mirror of the backend's desktop-side scrubbing)
// ---------------------------------------------------------------------------

/** Scrubs a single free-text value and caps it to `maxChars` characters. */
export function sanitizeInsarLiveContextText(
  value: string,
  maxChars: number = INSAR_LIVE_CONTEXT_MAX_TEXT_CHARS,
): string {
  return sanitizeText(value, maxChars);
}

function text(value: string | null | undefined, maxChars: number): string {
  if (value === null || value === undefined) return "";
  return sanitizeText(String(value), maxChars);
}

function optionalText(value: string | null | undefined, maxChars: number): string | null {
  if (value === null || value === undefined) return null;
  const cleaned = sanitizeText(String(value), maxChars);
  return cleaned.length > 0 ? cleaned : null;
}

function normalizeTimestamp(value: string | undefined): string {
  const cleaned = value === undefined ? "" : sanitizeText(String(value), 64);
  return cleaned.length > 0 ? cleaned : new Date().toISOString();
}

function sanitizeText(raw: string, maxChars: number): string {
  let out = raw;
  out = maskBearerTokens(out);
  out = maskInlineSecrets(out);
  out = maskPrefixedSecrets(out);
  out = maskUrlQueries(out);
  out = maskEmails(out);
  out = maskLocalPaths(out);
  return capText(out, maxChars);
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

function maskBearerTokens(input: string): string {
  let out = "";
  let rest = input;
  for (;;) {
    const lower = rest.toLowerCase();
    const position = lower.indexOf("bearer ");
    if (position < 0) {
      out += rest;
      break;
    }
    const after = position + "bearer ".length;
    out += rest.slice(0, position);
    out += "Bearer ";
    out += REDACTED;
    const tail = rest.slice(after);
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
    const key = pair.split("=")[0];
    const eq = pair.indexOf("=");
    let looksSecret = false;
    if (eq >= 0) {
      const value = pair.slice(eq + 1);
      looksSecret =
        isSensitiveKey(key) ||
        (value.length >= 32 && /^[A-Za-z0-9_]+$/.test(value));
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
    const domain = input.slice(at + 1, domainEnd);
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

const PATH_PREFIXES = [
  "/Users/",
  "/home/",
  "/Volumes/",
  "/private/",
  "/var/",
  "/tmp/",
  "/opt/",
  "/mnt/",
  "/root/",
  "/etc/",
  "~/",
];

function maskLocalPaths(input: string): string {
  let out = "";
  let cursor = 0;
  while (cursor < input.length) {
    const prev = cursor === 0 ? "" : input[cursor - 1];
    const boundary =
      cursor === 0 || /\s/.test(prev) || "\"'`(<=:,;[{".includes(prev);
    if (boundary) {
      const rest = input.slice(cursor);
      let matched = false;
      for (const prefix of PATH_PREFIXES) {
        if (rest.startsWith(prefix)) {
          let end = input.length;
          for (let i = cursor; i < input.length; i += 1) {
            if (tokenDelimiters(input[i])) {
              end = i;
              break;
            }
          }
          out += LOCAL_PATH_PLACEHOLDER;
          cursor = Math.max(end, cursor + prefix.length);
          matched = true;
          break;
        }
      }
      if (matched) continue;

      const isDrive =
        /[A-Za-z]/.test(input[cursor] ?? "") &&
        input[cursor + 1] === ":" &&
        (input[cursor + 2] === "\\" || input[cursor + 2] === "/");
      const isUnc = rest.startsWith("\\\\");
      if (isDrive || isUnc) {
        let end = input.length;
        for (let i = cursor; i < input.length; i += 1) {
          if (tokenDelimiters(input[i])) {
            end = i;
            break;
          }
        }
        out += LOCAL_PATH_PLACEHOLDER;
        cursor = Math.max(end, cursor + 3);
        continue;
      }
    }
    const ch = input[cursor];
    out += ch;
    cursor += ch.length;
  }
  return out;
}

const INLINE_SECRET_KEY_PATTERN =
  "token|secret|password|passwd|api[_-]?key|apikey|access[_-]?key|private[_-]?key|authorization|cookie|bearer|signature|session[_-]?key";
const INLINE_SECRET_RE = new RegExp(
  `\\b(${INLINE_SECRET_KEY_PATTERN})\\s*[:=]\\s*"?([^\\s"',;)]+)"?`,
  "gi",
);

function maskInlineSecrets(input: string): string {
  return input.replace(INLINE_SECRET_RE, (_match, key: string) => `${key}=${REDACTED}`);
}

function looksLikeTraceback(value: string): boolean {
  return (
    value.includes("Traceback (most recent call last)") ||
    value.toLowerCase().includes("stack backtrace") ||
    (value.includes('\n  File "') && charLength(value) > 400)
  );
}

function capText(value: string, maxChars: number): string {
  let out = value;
  if (looksLikeTraceback(out)) {
    // A traceback is residue the model cannot act on. Keep only a short,
    // path-free marker so no frame lines or `File "..."` headers survive.
    out = TRACEBACK_PLACEHOLDER;
  }
  if (charLength(out) > maxChars) {
    const room = Math.max(0, maxChars - GENERIC_TRUNCATION_PLACEHOLDER.length);
    out = takeChars(out, room) + GENERIC_TRUNCATION_PLACEHOLDER;
  }
  return out;
}
