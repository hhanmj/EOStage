/**
 * Single source of truth for AOI boundary and administrative preview styling
 * across Workbench 2D/3D maps and the Agent split-screen map.
 */

export const AOI_BOUNDARY_SSOT = {
  fillColor: "#ffffff",
  fillOpacity: 0,
  casingColor: "#0f172a",
  casingWidth: 5,
  casingOpacity: 0.88,
  outlineColor: "#ffffff",
  outlineWidth: 2.5,
  outlineOpacity: 1,
  lineJoin: "round" as const,
  lineCap: "round" as const,
} as const;

export const AOI_BBOX_FALLBACK_STYLE = {
  strokeColor: "#64748b",
  fillColor: "#64748b",
  fillOpacity: 0.04,
  lineWidth: 2,
  dashArray: [6, 4] as number[],
} as const;

export type BoundaryResolveTarget = {
  provider: "datav" | "nominatim";
  providerObjectId: string;
};

/**
 * Normalizes an `admin_boundary_search` preview identity into a canonical
 * `(provider, providerObjectId)` pair accepted by `resolveAdminBoundary`.
 * Strips both `"datav:"` and `"nominatim:"` prefixes and prefers an explicit
 * `preview_provider_object_id` when available.
 */
export function normalizeBoundaryResolveTarget(
  rawAdminCode: string | null | undefined,
  previewProvider?: string | null,
  explicitObjectId?: string | null
): BoundaryResolveTarget | null {
  const code = (rawAdminCode ?? "").trim();
  const explicit = (explicitObjectId ?? "").trim();
  const seed = explicit || code;
  if (!seed) return null;

  const provHint = (previewProvider ?? "").trim().toLowerCase();
  const hasOsmPrefix = (s: string) =>
    s.startsWith("nominatim:") ||
    s.startsWith("relation:") ||
    s.startsWith("way:") ||
    s.startsWith("node:");
  const isNominatim =
    provHint === "nominatim" || hasOsmPrefix(code) || hasOsmPrefix(seed);
  const isDatav =
    !isNominatim &&
    (provHint === "datav" ||
      code.startsWith("datav:") ||
      seed.startsWith("datav:") ||
      /^\d{6}$/.test(seed));

  const provider: "datav" | "nominatim" = isNominatim ? "nominatim" : "datav";
  let providerObjectId = seed;
  if (provider === "nominatim" && providerObjectId.startsWith("nominatim:")) {
    providerObjectId = providerObjectId.slice("nominatim:".length).trim();
  } else if (provider === "datav" && providerObjectId.startsWith("datav:")) {
    providerObjectId = providerObjectId.slice("datav:".length).trim();
  } else if (!isDatav && !isNominatim) {
    // Unknown provider prefix: strip known prefixes defensively if present.
    providerObjectId = providerObjectId.replace(/^(datav|nominatim):/, "").trim();
  }
  if (!providerObjectId) return null;
  return { provider, providerObjectId };
}
