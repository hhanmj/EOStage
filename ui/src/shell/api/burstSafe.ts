async function checkTauriDesktopHost(): Promise<boolean> {
  try {
    const { isTauriDesktopHost } = await import("../../lib/desktopShellBridge.ts");
    return isTauriDesktopHost();
  } catch {
    return false;
  }
}

export class BurstSafeRuntimeError extends Error {
  readonly code = "TAURI_RUNTIME_REQUIRED" as const;
  readonly command: string;

  constructor(command: string) {
    super(`${command} requires the Tauri desktop runtime.`);
    this.name = "BurstSafeRuntimeError";
    this.command = command;
  }
}

async function invokeBurstSafe<T>(
  command: string,
  args?: Record<string, unknown>,
): Promise<T> {
  if (!(await checkTauriDesktopHost())) {
    throw new BurstSafeRuntimeError(command);
  }
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(command, args);
}

export type SafePreflightMode = "inspect_only" | "inspect_and_patch";
export type ProcessorStatus = "ready" | "patchable" | "blocked" | "advisory_untested";

export interface SafePreflightIssue {
  code: string;
  severity: "error" | "warning" | "info";
  swath_stem?: string | null;
  message: string;
}

export interface SafeSwathPreflightReport {
  swath_stem: string;
  tiff_rel_path: string;
  xml_rel_path: string;
  tiff_image_width: number;
  tiff_image_length?: number;
  xml_number_of_samples: number | null;
  xml_samples_per_burst: number | null;
  width_aligned: boolean;
  number_of_samples_patched: boolean;
  slice_list_self_closing_detected: boolean;
  slice_list_patched: boolean;
  issues: SafePreflightIssue[];
}

export interface SafeProcessorReadinessMatrix {
  isce2: ProcessorStatus;
  gamma: ProcessorStatus;
  gmtsar: ProcessorStatus;
  snap: ProcessorStatus;
}

export interface SafePreflightReport {
  safe_dir: string;
  mode: SafePreflightMode;
  overall_ok: boolean;
  patched_file_count: number;
  swaths: SafeSwathPreflightReport[];
  processors: SafeProcessorReadinessMatrix;
  issues: SafePreflightIssue[];
}

export interface BurstSafeProbeRequest {
  burst_input_dir?: string | null;
  conda_env_path?: string | null;
}

export interface BurstSafeProbeResponse {
  conda_env_path: string | null;
  python_executable: string | null;
  burst2safe_available: boolean;
  burst2safe_version: string | null;
  gdal_available: boolean;
  tifffile_available: boolean;
  valid_burst_pairs: number;
  incomplete_burst_dirs: number;
  install_hint: string | null;
}

export interface BurstSafeExportRequest {
  burst_input_dir: string;
  output_dir: string;
  conda_env_path?: string | null;
  all_anns?: boolean;
  run_key?: string | null;
  timeout_secs?: number | null;
}

export interface BurstSafeExportResponse {
  safe_dir: string;
  safe_dirs?: string[];
  source_files_preserved: boolean;
  preflight: SafePreflightReport;
  preflights?: SafePreflightReport[];
  elapsed_ms: number;
}

export interface SafePreflightRequest {
  safe_dir: string;
  mode: SafePreflightMode;
}

export interface BurstSafeCancelResponse {
  cancelled: boolean;
}

export async function insarBurstSafeProbe(
  request: BurstSafeProbeRequest,
): Promise<BurstSafeProbeResponse> {
  return invokeBurstSafe<BurstSafeProbeResponse>("insar_burst_safe_probe", { request });
}

export async function insarBurstSafeExport(
  request: BurstSafeExportRequest,
): Promise<BurstSafeExportResponse> {
  return invokeBurstSafe<BurstSafeExportResponse>("insar_burst_safe_export", { request });
}

export async function insarBurstSafeValidate(
  request: SafePreflightRequest,
): Promise<SafePreflightReport> {
  return invokeBurstSafe<SafePreflightReport>("insar_burst_safe_validate", { request });
}

export async function insarBurstSafeCancel(
  runKey: string,
): Promise<BurstSafeCancelResponse> {
  return invokeBurstSafe<BurstSafeCancelResponse>("insar_burst_safe_cancel", {
    runKey,
    run_key: runKey,
  });
}
