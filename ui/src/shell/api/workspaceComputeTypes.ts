/**
 * Typed IPC wire contracts for Workspace V2, GeoCompute Provenance/Lineage,
 * SteerQueue, and Pinned-Context Compaction.
 *
 * Every field name matches the Rust serde wire shapes verbatim.
 */

export type WorkspaceAccessMode = "read_only_mount" | "scratch_root";
export type WorkspaceZone = "W" | "R";

export type WorkspaceRecord = {
  workspace_id: string;
  name: string;
  slug: string;
  root_dir: string | null;
  scratch_root: string;
  default_target_id: string;
  manifest_sha256: string | null;
  is_default: boolean;
  archived: boolean;
  created_at: string;
  updated_at: string;
};

export type WorkspaceSummaryView = {
  workspace: WorkspaceRecord;
  mount_count: number;
  ro_mount_count: number;
  has_spatial_context: boolean;
  manifest_in_sync: boolean;
  active: boolean;
};

export type WorkspaceDataMount = {
  mount_id: string;
  workspace_id: string;
  alias: string;
  uri: string;
  access_mode: WorkspaceAccessMode;
  media_hint: string | null;
  note: string;
  created_at: string;
  updated_at: string;
};

export type WorkspaceDataMountView = {
  mount: WorkspaceDataMount;
  resolved_local_path: string | null;
  exists_on_disk: boolean;
  zone: WorkspaceZone;
};

export type PythonEnvView = {
  kind: string;
  name: string;
  python_version: string;
  package_count: number;
};

export type WorkspaceSpatialContext = {
  workspace_id: string;
  aoi_name: string;
  aoi_bbox_json: string | null;
  aoi_geometry_json: string | null;
  time_range_json: string | null;
  active_basemap: string;
  viewport_json: string | null;
  extra_context_json: string;
  updated_at: string;
};

export type WorkspaceDetailView = {
  workspace: WorkspaceRecord;
  mounts: WorkspaceDataMountView[];
  spatial_context: WorkspaceSpatialContext | null;
  detected_python_envs: PythonEnvView[];
  conda_env?: string | null;
  manifest_path: string | null;
  manifest_synced: boolean;
  active: boolean;
};

export type WorkspaceMountInput = {
  alias: string;
  uri_or_path: string;
  access_mode?: WorkspaceAccessMode | null;
  media_hint?: string | null;
  note?: string | null;
};

export type WorkspaceSpatialUpdatePayload = {
  aoi_name: string;
  bbox_wgs84?: [number, number, number, number] | null;
  aoi_geometry_json?: string | null;
  preferred_crs?: string | null;
  time_range?: [string, string] | null;
  active_basemap?: string | null;
  viewport_json?: string | null;
  clear_aoi?: boolean;
};

export type WorkspaceCreatePayload = {
  name: string;
  root_dir: string;
  scratch_root?: string | null;
  default_target_id?: string | null;
  initial_spatial?: WorkspaceSpatialUpdatePayload | null;
  initial_conda_env?: string | null;
  initial_mounts?: WorkspaceMountInput[];
};

export type WorkspaceUpdatePayload = {
  workspace_id: string;
  name?: string | null;
  default_target_id?: string | null;
  conda_env?: string | null;
};

export type WorkspaceMountUpsertPayload = {
  workspace_id: string;
  alias: string;
  uri_or_path: string;
  access_mode?: WorkspaceAccessMode | null;
  media_hint?: string | null;
  note?: string | null;
};

export type GeoComputeStatus = "succeeded" | "failed" | "timed_out" | "cancelled";

export type GeoComputeArtifactStats = {
  min?: number | null;
  p2?: number | null;
  p50?: number | null;
  p98?: number | null;
  max?: number | null;
};

export type GeoComputeArtifactHealth = {
  crs?: string | null;
  shape: number[];
  dtype?: string | null;
  nodata?: number | string | null;
  valid_fraction: number;
  nan_fraction: number;
  stats?: GeoComputeArtifactStats | null;
  warnings: string[];
};

export type GeoComputeArtifactQuicklook = {
  artifact_id: string;
  png_rel_path: string;
  width: number;
  height: number;
  bbox_wgs84?: [number, number, number, number] | null;
};

export type GeoComputeArtifact = {
  rel_path: string;
  uri?: string;
  workspace_id?: string;
  kind: string;
  size_bytes: number;
  sha256: string;
  health_check?: GeoComputeArtifactHealth | null;
  quicklook?: GeoComputeArtifactQuicklook | null;
};

export type GeoComputeEnvFingerprint = {
  kind: string;
  name: string;
  python_version: string;
  key_packages?: Record<string, string>;
};

export type GeoComputeOutput = {
  run_id: string;
  workspace_id: string;
  script_id?: string | null;
  target_id: string;
  status: GeoComputeStatus;
  exit_code: number;
  duration_ms: number;
  script: {
    rel_path: string;
    sha256: string;
  };
  env_fingerprint: GeoComputeEnvFingerprint;
  logs: {
    stdout: string;
    stderr: string;
    truncated: boolean;
    complete: boolean;
    full_log_rel_path?: string | null;
  };
  artifacts: GeoComputeArtifact[];
  lineage_entry_id: string;
};

export type LineageInputRef = {
  alias: string;
  uri: string;
  access: string;
};

export type LineageOutputRef = {
  rel_path: string;
  sha256: string;
  size_bytes: number;
  valid_fraction?: number | null;
  crs?: string | null;
};

export type LineageEntry = {
  schema_version: number;
  lineage_entry_id: string;
  run_id: string;
  workspace_id: string;
  session_id?: string | null;
  timestamp_utc: string;
  target_id: string;
  inputs: LineageInputRef[];
  script: {
    rel_path: string;
    sha256: string;
  };
  args: string[];
  env_fingerprint: GeoComputeEnvFingerprint;
  exit_code: number;
  duration_ms: number;
  outputs: LineageOutputRef[];
  prev_entry_sha256: string;
};

export type RunManifestView = {
  workspace_id: string;
  run_id: string;
  manifest: Record<string, unknown>;
  lineage_entry: LineageEntry | null;
  chain_verified: boolean;
  repro_script: string;
};

export type WorkspaceLineageView = {
  workspace_id: string;
  entries: LineageEntry[];
  total_entries: number;
  chain_verified: boolean;
  chain_error: string | null;
};

export type LineageVerifyView = {
  workspace_id: string;
  verified: boolean;
  entry_count: number;
  error: string | null;
};

export type QuicklookDataUrlView = {
  data_url: string;
  width: number;
  height: number;
  size_bytes: number;
};

export type ReproScriptExportView = {
  workspace_id: string;
  run_id: string;
  filename: string;
  python_script: string;
  script_sha256: string | null;
  embedded_source: boolean;
};

export type ReproScriptSaveResult = {
  ok: boolean;
  cancelled: boolean;
  destination: string | null;
  bytes_written: number;
};

export type LineageBundleExportResult = {
  ok: boolean;
  cancelled: boolean;
  workspace_id: string;
  run_id: string | null;
  out_dir: string | null;
  prov_jsonld_path: string | null;
  stac_processing_path: string | null;
  repro_manifest_path: string | null;
  mounts_example_path: string | null;
  reproduce_py_path: string | null;
  reproduce_sh_path: string | null;
  copied_scripts: string[];
  entry_count: number;
};

export type SteerChannel = "steer" | "aside" | "follow_up";

export type SteerItem = {
  steer_id: string;
  channel: SteerChannel;
  text: string;
  optimistic_id?: string | null;
  enqueued_at_ms: number;
};

export type SteerAppliedEvent = {
  steer_id: string;
  channel: "steer" | "aside" | "follow_up";
  optimistic_id?: string | null;
  text: string;
  enqueued_at_ms?: number;
};

export type CompactionPhase = "started" | "completed" | "failed";

export type CompactionStatusEvent = {
  phase: CompactionPhase;
  before_tokens: number;
  after_tokens: number;
  compacted_turns: number;
  preserved_aoi: boolean;
  preserved_constraints_count: number;
  preserved_mounts_count: number;
  error_code?: string | null;
};

/** Exact Rust wire struct `insar_agent::history::PinnedConstraint`. */
export type PinnedConstraint = {
  id: string;
  text: string;
  scope?: string;
  created_at?: string;
};
