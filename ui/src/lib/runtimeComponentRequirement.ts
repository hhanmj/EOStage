import type { ExtensionRegistryEntry, RuntimeComponentsReport } from "./bridge.ts";

export type RequiredRuntimeComponentId =
  | "native-gis-runtime"
  | "vertical-grid-egm96"
  | "vertical-grid-egm2008";

export type RuntimeComponentPromptReason =
  | "dem_download_convert"
  | "dem_antimeridian"
  | "local_dem_convert"
  | "optical_aoi_clip"
  | "vector_reproject"
  | "xyz_tile_stitch"
  | "xyz_gcj02_rectify"
  | "failed_task";

const COMPONENT_PRIORITY: readonly RequiredRuntimeComponentId[] = [
  "native-gis-runtime",
  "vertical-grid-egm2008",
  "vertical-grid-egm96",
];

function uniqueOrderedComponents(
  items: readonly RequiredRuntimeComponentId[],
): RequiredRuntimeComponentId[] {
  const present = new Set(items);
  return COMPONENT_PRIORITY.filter((id) => present.has(id));
}

/**
 * Determine which optional native GIS components are needed for DEM conversion
 * (orthometric-to-WGS84 ellipsoid or SARscape output) given a datum or dataset code.
 */
export function requiredComponentsForDemConversion(
  sourceDatumOrDataset?: string | null,
): RequiredRuntimeComponentId[] {
  const token = String(sourceDatumOrDataset || "")
    .trim()
    .toUpperCase();
  if (!token || token === "AUTO") {
    return ["native-gis-runtime", "vertical-grid-egm2008", "vertical-grid-egm96"];
  }
  if (
    token === "WGS84_ELLIPSOID" ||
    token === "ELLIPSOID" ||
    token === "NISAR_DEM" ||
    token.endsWith("_ELLIPSOIDAL")
  ) {
    return ["native-gis-runtime"];
  }
  if (
    token === "EGM2008" ||
    token.startsWith("COP") ||
    token === "FABDEM" ||
    token.startsWith("FABDEM_")
  ) {
    return ["native-gis-runtime", "vertical-grid-egm2008"];
  }
  return ["native-gis-runtime", "vertical-grid-egm96"];
}

/**
 * Compare required component IDs against the inspected runtime report.
 * Only components marked both `status === "ready"` and `verified === true` satisfy readiness.
 */
export function findMissingRuntimeComponents(
  report: RuntimeComponentsReport | null | undefined,
  required: readonly RequiredRuntimeComponentId[],
): RequiredRuntimeComponentId[] {
  const ordered = uniqueOrderedComponents(required);
  if (!report || !Array.isArray(report.components)) {
    return ordered;
  }
  const byId = new Map(report.components.map((item) => [item.id, item]));
  return ordered.filter((id) => {
    const item = byId.get(id);
    return !(item && item.status === "ready" && item.verified === true);
  });
}

function flattenErrorStrings(err: unknown, depth = 0): string {
  if (err == null || depth > 4) return "";
  if (typeof err === "string") return err;
  if (err instanceof Error) {
    const extra = flattenErrorStrings((err as unknown as Record<string, unknown>).cause, depth + 1);
    return `${err.message} ${extra}`.trim();
  }
  if (typeof err === "object") {
    const record = err as Record<string, unknown>;
    const parts = [
      record.code,
      record.message_key,
      record.context,
      record.message,
      record.message_zh,
      record.reason_zh,
      record.error,
      record.detail,
    ].map((part) => flattenErrorStrings(part, depth + 1));
    return parts.filter(Boolean).join(" ");
  }
  return String(err);
}

/**
 * Inspect a UI/backend error value and identify which missing GIS component(s) caused it,
 * or return an empty array if the failure is unrelated to local GIS components.
 */
export function detectMissingComponentsFromError(
  err: unknown,
  context?: { sourceDatumOrDataset?: string | null },
): RequiredRuntimeComponentId[] {
  const text = flattenErrorStrings(err);
  if (!text) return [];
  const upper = text.toUpperCase();
  const missing: RequiredRuntimeComponentId[] = [];

  if (
    upper.includes("GIS_ENGINE_UNAVAILABLE") ||
    upper.includes("GIS_RUNTIME_UNAVAILABLE") ||
    upper.includes("DEM_NATIVE_GIS_UNAVAILABLE") ||
    upper.includes("XYZ_STITCH_UNAVAILABLE") ||
    upper.includes("GCJ02_RECTIFICATION_UNAVAILABLE") ||
    (upper.includes("V3_STORE_READINESS_UNSUPPORTED") &&
      upper.includes("FORMAL_DEM_DOWNLOAD"))
  ) {
    missing.push("native-gis-runtime");
  }

  if (
    upper.includes("VERTICAL_GRID_MISSING") ||
    upper.includes("VERTICAL_GRID_IDENTITY_MISMATCH")
  ) {
    if (upper.includes("EGM96")) {
      missing.push("vertical-grid-egm96");
    }
    if (upper.includes("EGM2008")) {
      missing.push("vertical-grid-egm2008");
    }
    if (
      !missing.includes("vertical-grid-egm96") &&
      !missing.includes("vertical-grid-egm2008")
    ) {
      const hinted = requiredComponentsForDemConversion(context?.sourceDatumOrDataset).filter(
        (id) => id !== "native-gis-runtime",
      );
      if (hinted.length > 0) {
        missing.push(...hinted);
      } else {
        missing.push("vertical-grid-egm2008", "vertical-grid-egm96");
      }
    }
  }

  return uniqueOrderedComponents(missing);
}

function normalizeHostPlatformKey(hostPlatform?: string | null): string {
  const raw = String(hostPlatform || "").trim().toLowerCase();
  if (!raw) return "";
  if (raw === "darwin-arm64" || raw === "macos-arm64") return "macos-aarch64";
  if (raw === "darwin-x64" || raw === "macos-x64") return "macos-x86_64";
  if (raw === "win32-x64" || raw === "windows-x64") return "windows-x86_64";
  if (raw === "win32-arm64" || raw === "windows-arm64") return "windows-aarch64";
  if (raw === "linux-x64") return "linux-x86_64";
  if (raw === "linux-arm64") return "linux-aarch64";
  return raw;
}

export function resolveRegistryPackageForHost(
  entry: ExtensionRegistryEntry,
  hostPlatform?: string | null,
): { url: string; sha256?: string; size?: number; unpacked_size?: number } | null {
  const rawKey = String(hostPlatform || "").trim();
  const platformKey = normalizeHostPlatformKey(rawKey);
  if (
    Array.isArray(entry.platforms) &&
    entry.platforms.length > 0 &&
    platformKey &&
    !entry.platforms.some((p) => normalizeHostPlatformKey(p) === platformKey)
  ) {
    return null;
  }
  const directPkg =
    (rawKey && entry.platform_packages && entry.platform_packages[rawKey]) ||
    (platformKey && entry.platform_packages && entry.platform_packages[platformKey]) ||
    null;
  if (directPkg && typeof directPkg.package === "string" && directPkg.package.trim()) {
    return {
      url: directPkg.package.trim(),
      sha256: directPkg.sha256,
      size: directPkg.size,
      ...(typeof directPkg.unpacked_size === "number" ? { unpacked_size: directPkg.unpacked_size } : {}),
    };
  }
  if (typeof entry.package === "string" && entry.package.trim()) {
    return {
      url: entry.package.trim(),
      sha256: entry.sha256,
      size: entry.size,
      ...(typeof entry.unpacked_size === "number" ? { unpacked_size: entry.unpacked_size } : {}),
    };
  }
  return null;
}

const KNOWN_UNPACKED_RUNTIME_BYTES: Record<string, { macos: number; windows: number; defaultBytes: number }> = {
  "native-gis-runtime": {
    macos: 45_700_000,
    windows: 82_000_000,
    defaultBytes: 45_700_000,
  },
  "vertical-grid-egm96": {
    macos: 2_710_815,
    windows: 2_710_815,
    defaultBytes: 2_710_815,
  },
  "vertical-grid-egm2008": {
    macos: 80_585_622,
    windows: 80_585_622,
    defaultBytes: 80_585_622,
  },
};

export function resolveComponentEstimatedDiskBytes(
  componentId: string,
  entry?: { unpacked_size?: number; size?: number } | null,
  hostPkg?: { unpacked_size?: number; size?: number } | null,
  hostPlatform?: string | null,
): number {
  if (hostPkg?.unpacked_size && hostPkg.unpacked_size > 0) {
    return hostPkg.unpacked_size;
  }
  if (entry?.unpacked_size && entry.unpacked_size > 0) {
    return entry.unpacked_size;
  }
  const known = KNOWN_UNPACKED_RUNTIME_BYTES[componentId];
  if (known) {
    const lower = String(hostPlatform || "").toLowerCase();
    if (lower.startsWith("win") || lower.includes("windows") || lower.includes("win32") || lower.includes("win64")) {
      return known.windows;
    }
    if (lower.includes("mac") || lower.includes("darwin")) return known.macos;
    return known.defaultBytes;
  }
  if (hostPkg?.size && hostPkg.size > 0) return hostPkg.size;
  if (entry?.size && entry.size > 0) return entry.size;
  return 0;
}

const ALWAYS_HIDDEN_SETTINGS_RUNTIME_COMPONENT_IDS: ReadonlySet<string> = new Set([
  "compat-worker",
]);

const UNSHIPPED_PLACEHOLDER_RUNTIME_COMPONENT_IDS: ReadonlySet<string> = new Set([
  "whitebox-cli",
  "duckdb-cli",
  "rustgis-cli",
]);

const UNSHIPPED_RUNTIME_COMPONENT_STATUSES: ReadonlySet<string> = new Set([
  "planned",
  "coming_soon",
  "unavailable",
]);

export interface RuntimeComponentVisibilityInput {
  id: string;
  status?: string | null;
  file_count?: number | null;
  total_bytes?: number | null;
  installed_file_count?: number | null;
  installed_size_bytes?: number | null;
  installed_files?: readonly unknown[] | null;
}

/**
 * Check whether a runtime component carries positive evidence of being
 * installed on disk (ready/partial status or non-zero installed files/bytes).
 */
export function hasPositiveRuntimeInstallEvidence(
  component: Omit<RuntimeComponentVisibilityInput, "id">,
): boolean {
  const status = String(component.status || "").trim().toLowerCase();
  if (status === "ready" || status === "partial") {
    return true;
  }
  if (typeof component.file_count === "number" && component.file_count > 0) {
    return true;
  }
  if (typeof component.total_bytes === "number" && component.total_bytes > 0) {
    return true;
  }
  if (
    typeof component.installed_file_count === "number" &&
    component.installed_file_count > 0
  ) {
    return true;
  }
  if (
    typeof component.installed_size_bytes === "number" &&
    component.installed_size_bytes > 0
  ) {
    return true;
  }
  if (
    Array.isArray(component.installed_files) &&
    component.installed_files.length > 0
  ) {
    return true;
  }
  return false;
}

/**
 * Determine whether a runtime component reported by the host should be shown
 * in Settings -> Runtime & Tools.
 * - `compat-worker` is always hidden.
 * - Components with positive installation evidence (`ready`/`partial` or
 *   non-zero installed files/bytes) stay visible so users can inspect, repair,
 *   or uninstall existing installations.
 * - Uninstalled placeholder managed CLI cards (`whitebox-cli`, `duckdb-cli`,
 *   `rustgis-cli`, or `underDevelopment: true`) and uninstalled
 *   `planned`/`coming_soon`/`unavailable` statuses are hidden.
 */
export function isRuntimeComponentVisibleInSettings(
  component: RuntimeComponentVisibilityInput,
  options?: { underDevelopment?: boolean },
): boolean {
  const id = String(component.id || "").trim();
  if (ALWAYS_HIDDEN_SETTINGS_RUNTIME_COMPONENT_IDS.has(id)) {
    return false;
  }
  if (hasPositiveRuntimeInstallEvidence(component)) {
    return true;
  }
  const status = String(component.status || "").trim().toLowerCase();
  if (UNSHIPPED_RUNTIME_COMPONENT_STATUSES.has(status)) {
    return false;
  }
  if (
    UNSHIPPED_PLACEHOLDER_RUNTIME_COMPONENT_IDS.has(id) ||
    Boolean(options?.underDevelopment)
  ) {
    return false;
  }
  return true;
}
