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

export function resolveRegistryPackageForHost(
  entry: ExtensionRegistryEntry,
  hostPlatform?: string | null,
): { url: string; sha256?: string; size?: number; unpacked_size?: number } | null {
  const platformKey = String(hostPlatform || "").trim();
  if (platformKey && entry.platform_packages && entry.platform_packages[platformKey]) {
    const pkg = entry.platform_packages[platformKey];
    if (pkg && typeof pkg.package === "string" && pkg.package.trim()) {
      return {
        url: pkg.package.trim(),
        sha256: pkg.sha256,
        size: pkg.size,
        ...(typeof pkg.unpacked_size === "number" ? { unpacked_size: pkg.unpacked_size } : {}),
      };
    }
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
