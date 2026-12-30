import type { GeoComputeStatus } from "./workspaceComputeTypes.ts";

export type NetworkPolicy = "deny" | "allow_localhost";
export type GeeScriptLanguage = "python" | "javascript";

export type ScriptComputeTarget =
  | { kind: "local_python_geo_compute"; env_name: string; network_policy: NetworkPolicy }
  | { kind: "cloud_gee"; language: GeeScriptLanguage; project_id?: string | null; bbox: [number, number, number, number]; scale_m?: number | null }
  | { kind: "cloud_openeo"; backend_url: string; collection_id?: string | null };

export type ParameterValueType = "number" | "integer" | "string" | "boolean" | "bbox" | "date_range";
export type ParameterBindMode = "inline_const" | "cli_arg";

export interface ScriptParameterBinding {
  key: string; label: string; value_type: ParameterValueType; value: unknown; default_value: unknown;
  unit?: string | null; min?: number | null; max?: number | null; bind_mode: ParameterBindMode;
}

export interface ScriptInputMount {
  mount_name: string; data_uri: string; read_only: boolean; expected_sha256?: string | null;
}

export interface ExpectedLayerBinding {
  layer_key: string; rel_path_or_role: string; expected_kind: string; title: string;
}

export interface ScriptOutputZoneW {
  workspace_id: string; output_rel_dir: string; expected_layers: ExpectedLayerBinding[];
}

export interface ExecutableScriptArtifact {
  schema_version: number; script_id: string; title: string; session_id: string;
  origin_event_seq?: number | null; target: ScriptComputeTarget; script_rel_path: string;
  current_version: number; parameters: ScriptParameterBinding[]; zone_r_inputs: ScriptInputMount[];
  zone_w_output: ScriptOutputZoneW; timeout_sec: number; created_at_utc: string;
  updated_at_utc: string; last_run_id?: string | null; last_run_status?: GeoComputeStatus | null;
}

export type ScriptRevisionSource = "agent_generated" | "user_edited" | "agent_fix" | "rollback";

export interface ScriptRevisionSnapshot {
  version: number; parent_version?: number | null; source: ScriptRevisionSource;
  script_sha256: string; byte_len: number; line_count: number;
  parameters_snapshot: ScriptParameterBinding[]; created_at_utc: string;
  run_id?: string | null; run_status?: GeoComputeStatus | null; duration_ms?: number | null;
  diff_summary?: { added_lines: number; removed_lines: number } | null;
}

export interface LineDiffHunk {
  old_start: number; old_count: number; new_start: number; new_count: number;
  lines: Array<{ kind: "context" | "added" | "removed"; old_line?: number | null; new_line?: number | null; text: string }>;
}

export interface CodeRunnerReviewFinding {
  severity: "ERROR" | "WARN" | "INFO" | string; code: string; line: number; message: string;
}

export interface CodeRunnerGetScriptResponse {
  artifact: ExecutableScriptArtifact; code: string; revisions: ScriptRevisionSnapshot[];
}

export interface CodeRunnerRegisterScriptRequest {
  workspace_id: string;
  script_id?: string | null;
  title: string;
  session_id?: string | null;
  target: ScriptComputeTarget;
  script_rel_path: string;
  code: string;
  parameters?: ScriptParameterBinding[];
  timeout_sec?: number | null;
  truncated?: boolean;
}

export interface CodeRunnerInspectResponse {
  findings: CodeRunnerReviewFinding[]; blocked_reasons: string[]; approval_id?: string | null;
}

export interface CodeRunnerExecuteResponse { run_id: string; version: number; }
export interface CodeRunnerCancelResponse { cancelled: boolean; }
export interface CodeRunnerVersionDiffResponse {
  hunks: LineDiffHunk[]; added_lines: number; removed_lines: number; truncated?: boolean;
}
export interface CodeRunnerRollbackResponse {
  new_version: number;
  code: string;
  parameters?: ScriptParameterBinding[];
}

export interface CodeRunnerLogChunkEvent {
  run_id: string; script_id: string; stream: "stdout" | "stderr"; seq: number; text: string; truncated: boolean;
}

export interface CodeRunnerStatusEvent {
  run_id: string; script_id: string; version: number; status: GeoComputeStatus | "running";
  exit_code?: number | null; duration_ms?: number | null; error_line?: number | null; error_summary?: string | null;
}

export interface CodeRunnerArtifactUpdatedEvent {
  run_id: string; script_id: string; source_kind: "geo_compute" | "gee_cloud";
  workspace_id?: string | null;
  artifact?: ExecutableScriptArtifact | null;
  layer_records?: Array<Record<string, unknown>>;
  files?: Array<{ rel_path: string; kind?: string; title?: string }>;
  lineage_entry_id: string;
}

export interface CodeRunnerFixContext {
  scriptId: string; scriptRelPath: string; version: number; targetSummary: string;
  errorLine: number | null; errorSummary: string; stderrExcerpt: string;
  codeSnippetAroundError: string; unifiedDiff: string;
}

function sanitizeSegment(raw: string): string {
  return raw.trim().replace(/[^A-Za-z0-9._-]+/g, "_").replace(/^_+|_+$/g, "") || "default";
}

/**
 * Returns the CloudGee registration bbox: preserves an explicit finite WGS84 bbox,
 * or returns `[0, 0, 0, 0]` sentinel when omitted so backend `run_in_background`
 * falls back to `workspace_spatial_contexts` (`ctx.aoi`) instead of running planet-wide.
 */
export function resolveCloudGeeRegistrationBbox(
  bbox?: [number, number, number, number] | null,
): [number, number, number, number] {
  if (
    Array.isArray(bbox) &&
    bbox.length === 4 &&
    bbox.every((v) => typeof v === "number" && Number.isFinite(v)) &&
    (bbox[0] !== 0 || bbox[1] !== 0 || bbox[2] !== 0 || bbox[3] !== 0)
  ) {
    return [bbox[0], bbox[1], bbox[2], bbox[3]];
  }
  return [0, 0, 0, 0];
}

/** Deterministic MapLayerRegistry ID; strictly prevents `geo_compute` from using `gee:` prefix. */
export function buildCodeRunnerLayerId(
  sourceKind: "geo_compute" | "gee_cloud",
  scriptId: string,
  layerKey: string,
): string {
  const prefix = sourceKind === "geo_compute" ? "geo-compute" : "gee-cloud";
  return `${prefix}:${sanitizeSegment(scriptId)}:${sanitizeSegment(layerKey)}`;
}

/** Redacts credentials (including dotted `ya29.c.*` and dict-formatted env tokens) and local home paths. */
export function redactCodeRunnerDiagnosticText(raw: string): string {
  return raw
    .replace(/(['"]?EOSTAGE_GEE_ACCESS_TOKEN['"]?[ \t]*[:=][ \t]*)(['"]?)[^\s'",}\]]+\2/gi, "$1[REDACTED]")
    .replace(/\bya29\.[A-Za-z0-9\-._~+/]+=*/g, "[REDACTED_TOKEN]")
    .replace(/\bBearer[ \t]+[A-Za-z0-9\-._~+/]+=*/gi, "Bearer [REDACTED]")
    .replace(/\bAIza[0-9A-Za-z\-_]{20,}/g, "[REDACTED_API_KEY]")
    .replace(/\/Users\/[^/\s"'`]+/g, "/Users/[USER]")
    .replace(/\/home\/[^/\s"'`]+/g, "/home/[USER]")
    .replace(/[A-Za-z]:[\\/]+Users[\\/]+[^\\/\s"'`]+/gi, "C:/Users/[USER]");
}

/** Formats a parameter value as a safe Python or JavaScript literal (preserving arrays for bbox/date_range). */
export function formatInlineParamLiteral(
  param: ScriptParameterBinding,
  nextVal: unknown,
  language: GeeScriptLanguage = "python",
): string | null {
  if (param.value_type === "boolean") {
    if (language === "javascript") return nextVal ? "true" : "false";
    return nextVal ? "True" : "False";
  }
  if (param.value_type === "number" || param.value_type === "integer") {
    if (typeof nextVal !== "number" || !Number.isFinite(nextVal)) return null;
    return param.value_type === "integer" ? String(Math.trunc(nextVal)) : String(nextVal);
  }
  if (param.value_type === "bbox" || param.value_type === "date_range") {
    if (Array.isArray(nextVal) || (nextVal !== null && typeof nextVal === "object")) {
      return JSON.stringify(nextVal);
    }
    if (typeof nextVal === "string") {
      try {
        const parsed = JSON.parse(nextVal);
        if (Array.isArray(parsed)) return JSON.stringify(parsed);
      } catch {
        return null;
      }
    }
    return null;
  }
  return JSON.stringify(String(nextVal ?? ""));
}

/**
 * Updates `# @param KEY = ...` / `// @param KEY = ...` and assignment lines strictly on a single horizontal line
 * using callback replacement (immune to cross-line `\s*` swallowing and `$&`/`$$`/`$1` corruption).
 */
export function syncInlineParamInCode(
  code: string,
  param: ScriptParameterBinding,
  nextVal: unknown,
  language: GeeScriptLanguage = "python",
): string {
  if (param.bind_mode !== "inline_const") return code;
  const lit = formatInlineParamLiteral(param, nextVal, language);
  if (lit === null) return code;
  const escaped = param.key.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  if (language === "javascript") {
    const jsCommentRe = new RegExp(`^([ \\t]*\\/\\/[ \\t]*@param[ \\t]+${escaped}[ \\t]*=[ \\t]*)([^\\r\\n]*)$`, "m");
    const jsAssignRe = new RegExp(
      `^([ \\t]*(?:(?:var|let|const)[ \\t]+)?${escaped}[ \\t]*=[ \\t]*)([^;\\r\\n]*)(;?[ \\t]*)$`,
      "m",
    );
    return code
      .replace(jsCommentRe, (_, prefix: string) => `${prefix}${lit}`)
      .replace(jsAssignRe, (_, prefix: string, _old: string, suffix: string) => `${prefix}${lit}${suffix}`);
  }
  const commentRe = new RegExp(`^([ \\t]*#[ \\t]*@param[ \\t]+${escaped}[ \\t]*=[ \\t]*)([^\\r\\n]*)$`, "m");
  const assignRe = new RegExp(`^([ \\t]*${escaped}[ \\t]*=[ \\t]*)([^\\r\\n]*)$`, "m");
  return code
    .replace(commentRe, (_, prefix: string) => `${prefix}${lit}`)
    .replace(assignRe, (_, prefix: string) => `${prefix}${lit}`);
}

/** Reads inline parameter literals from edited code so manual code edits are not overwritten on run. */
export function reconcileInlineParamsFromCode(
  code: string,
  parameters: ScriptParameterBinding[],
  language: GeeScriptLanguage = "python",
): ScriptParameterBinding[] {
  return parameters.map((param) => {
    if (param.bind_mode !== "inline_const") return param;
    const escaped = param.key.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const raw = language === "javascript"
      ? (() => {
          const assignMatch = code.match(
            new RegExp(`^[ \\t]*(?:(?:var|let|const)[ \\t]+)?${escaped}[ \\t]*=[ \\t]*([^;\\r\\n]+)`, "m"),
          );
          const commentMatch = code.match(
            new RegExp(`^[ \\t]*\\/\\/[ \\t]*@param[ \\t]+${escaped}[ \\t]*=[ \\t]*([^\\r\\n]+)`, "m"),
          );
          const assignVal = assignMatch?.[1]?.replace(/\/\/.*$/, "") ?? "";
          return (assignVal || commentMatch?.[1] || "").trim();
        })()
      : (() => {
          const assignMatch = code.match(new RegExp(`^[ \\t]*${escaped}[ \\t]*=[ \\t]*([^\\r\\n#]+)`, "m"));
          const commentMatch = code.match(new RegExp(`^[ \\t]*#[ \\t]*@param[ \\t]+${escaped}[ \\t]*=[ \\t]*([^\\r\\n]+)`, "m"));
          return (assignMatch?.[1] ?? commentMatch?.[1] ?? "").trim();
        })();
    if (!raw) return param;
    if (param.value_type === "boolean") {
      if (raw === "True" || raw === "true") return { ...param, value: true };
      if (raw === "False" || raw === "false") return { ...param, value: false };
      return param;
    }
    if (param.value_type === "integer" && /^-?\d+$/.test(raw)) {
      return { ...param, value: Number.parseInt(raw, 10) };
    }
    if (param.value_type === "number" && /^-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?$/.test(raw)) {
      const n = Number(raw);
      return Number.isFinite(n) ? { ...param, value: n } : param;
    }
    if (param.value_type === "bbox" || param.value_type === "date_range") {
      try {
        const parsed = JSON.parse(raw);
        if (Array.isArray(parsed)) return { ...param, value: parsed };
      } catch { /* keep existing */ }
      return param;
    }
    if (param.value_type === "string") {
      try {
        if (raw.startsWith('"') && raw.endsWith('"')) return { ...param, value: JSON.parse(raw) };
        if (raw.startsWith("'") && raw.endsWith("'")) return { ...param, value: raw.slice(1, -1) };
      } catch { /* keep existing */ }
    }
    return param;
  });
}

/** Builds a compact line-level unified diff summary truncated to `maxBytes` (default 4 KiB). */
export function buildCompactUnifiedDiff(baseCode: string, currentCode: string, maxBytes = 4096): string {
  if (baseCode === currentCode) return "";
  const oldLines = baseCode.split("\n");
  const newLines = currentCode.split("\n");
  const maxLen = Math.max(oldLines.length, newLines.length);
  const out: string[] = [];
  for (let i = 0; i < maxLen; i += 1) {
    const a = oldLines[i];
    const b = newLines[i];
    if (a === b) continue;
    if (a !== undefined) out.push(`-L${i + 1}: ${a}`);
    if (b !== undefined) out.push(`+L${i + 1}: ${b}`);
  }
  const joined = out.join("\n");
  return joined.length > maxBytes ? `${joined.slice(0, maxBytes - 16)}\n...[truncated]` : joined;
}
