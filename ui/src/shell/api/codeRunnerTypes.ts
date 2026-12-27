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

export interface CodeRunnerInspectResponse {
  findings: CodeRunnerReviewFinding[]; blocked_reasons: string[]; approval_id?: string | null;
}

export interface CodeRunnerExecuteResponse { run_id: string; version: number; }
export interface CodeRunnerCancelResponse { cancelled: boolean; }
export interface CodeRunnerVersionDiffResponse { hunks: LineDiffHunk[]; added: number; removed: number; }
export interface CodeRunnerRollbackResponse { new_version: number; code: string; }

export interface CodeRunnerLogChunkEvent {
  run_id: string; script_id: string; stream: "stdout" | "stderr"; seq: number; text: string; truncated: boolean;
}

export interface CodeRunnerStatusEvent {
  run_id: string; script_id: string; version: number; status: GeoComputeStatus | "running";
  exit_code?: number | null; duration_ms?: number | null; error_line?: number | null; error_summary?: string | null;
}

export interface CodeRunnerArtifactUpdatedEvent {
  run_id: string; script_id: string; source_kind: "geo_compute" | "gee_cloud";
  layer_records: Array<Record<string, unknown>>;
  files: Array<{ rel_path: string; kind?: string; title?: string }>;
  lineage_entry_id: string;
}

export interface CodeRunnerFixContext {
  scriptId: string; scriptRelPath: string; version: number; targetSummary: string;
  errorLine: number | null; errorSummary: string; stderrExcerpt: string; codeSnippetAroundError: string;
}

function sanitizeSegment(raw: string): string {
  return raw.trim().replace(/[^A-Za-z0-9._-]+/g, "_").replace(/^_+|_+$/g, "") || "default";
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

/** Redacts credentials and local home paths before handing diagnostics back to the Agent. */
export function redactCodeRunnerDiagnosticText(raw: string): string {
  return raw
    .replace(/EOSTAGE_GEE_ACCESS_TOKEN\s*=\s*\S+/gi, "EOSTAGE_GEE_ACCESS_TOKEN=[REDACTED]")
    .replace(/\bya29\.[A-Za-z0-9\-_]+/g, "[REDACTED_TOKEN]")
    .replace(/\bBearer\s+[A-Za-z0-9\-._~+/]+=*/gi, "Bearer [REDACTED]")
    .replace(/\bAIza[0-9A-Za-z\-_]{20,}/g, "[REDACTED_API_KEY]")
    .replace(/\/Users\/[^/\s"'`]+/g, "/Users/[USER]")
    .replace(/[A-Za-z]:\\Users\\[^\\\s"'`]+/g, "C:\\Users\\[USER]");
}
