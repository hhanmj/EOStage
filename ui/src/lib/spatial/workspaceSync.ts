import type { StageAnnotationItem } from "@/shell/api/agentStreamLogic";
import { publishSpatialGlobeCommand, type SpatialGlobeCommandScope } from "./spatialGlobeBus";

export function spatialBboxFromPayload(
  payload: Record<string, any>
): [number, number, number, number] | undefined {
  const raw = payload.bbox;
  return Array.isArray(raw) &&
    raw.length === 4 &&
    raw.every((value: unknown) => typeof value === "number" && Number.isFinite(value))
    ? (raw as [number, number, number, number])
    : undefined;
}

export function spatialAnnotationsFromPayload(
  payload: Record<string, any>
): StageAnnotationItem[] | undefined {
  if (!Array.isArray(payload.stage_annotations)) return undefined;
  return payload.stage_annotations
    .slice(0, 12)
    .map((entry: unknown): StageAnnotationItem | null => {
      if (!entry || typeof entry !== "object") return null;
      const obj = entry as Record<string, unknown>;
      const lng = typeof obj.lng === "number" && Number.isFinite(obj.lng) ? obj.lng : null;
      const lat = typeof obj.lat === "number" && Number.isFinite(obj.lat) ? obj.lat : null;
      const title = typeof obj.title === "string" && obj.title.trim() ? obj.title.trim() : null;
      if (lng === null || lat === null || !title) return null;
      const category =
        obj.category === "epicenter" ||
        obj.category === "hazard" ||
        obj.category === "station" ||
        obj.category === "hotspot" ||
        obj.category === "info"
          ? obj.category
          : undefined;
      return {
        lng,
        lat,
        title,
        ...(typeof obj.detail === "string" && obj.detail.trim()
          ? { detail: obj.detail.trim() }
          : {}),
        ...(category ? { category } : {}),
      };
    })
    .filter((entry: StageAnnotationItem | null): entry is StageAnnotationItem => entry !== null);
}

export function publishSpatialWorkspacePayload(
  payload: Record<string, any>,
  includeView = true,
  scope?: SpatialGlobeCommandScope
): void {
  const bbox = spatialBboxFromPayload(payload);
  const overlayId = typeof payload.overlay_id === "string" ? payload.overlay_id.trim() : "";
  const orbitDirection =
    payload.orbit_direction === "ascending" ||
    payload.orbit_direction === "descending" ||
    payload.orbit_direction === "both"
      ? payload.orbit_direction
      : undefined;
  if (overlayId) {
    publishSpatialGlobeCommand({
      type: "attach_overlay",
      ...scope,
      overlayId,
      bbox,
      orbitDirection,
      recommendedOrbit:
        payload.recommended_orbit === "ascending" ||
        payload.recommended_orbit === "descending"
          ? payload.recommended_orbit
          : null,
      summaryZh: typeof payload.summary_zh === "string" ? payload.summary_zh : null,
    });
  }
  if (!includeView) return;
  const parsedSimTimeMs =
    typeof payload.sim_time_iso === "string" ? Date.parse(payload.sim_time_iso) : NaN;
  publishSpatialGlobeCommand({
    type: "set_view",
    ...scope,
    projection:
      payload.projection === "globe" || payload.projection === "mercator"
        ? payload.projection
        : undefined,
    terrain3d: typeof payload.terrain_3d === "boolean" ? payload.terrain_3d : undefined,
    satellitesLive:
      typeof payload.satellites_live === "boolean" ? payload.satellites_live : undefined,
    pitchDeg:
      typeof payload.pitch_deg === "number" && Number.isFinite(payload.pitch_deg)
        ? payload.pitch_deg
        : undefined,
    bearingDeg:
      typeof payload.bearing_deg === "number" && Number.isFinite(payload.bearing_deg)
        ? payload.bearing_deg
        : undefined,
    zoom:
      typeof payload.zoom === "number" && Number.isFinite(payload.zoom)
        ? payload.zoom
        : undefined,
    orbitTour: typeof payload.orbit_tour === "boolean" ? payload.orbit_tour : undefined,
    simTimeMs: Number.isFinite(parsedSimTimeMs) ? parsedSimTimeMs : undefined,
    bbox,
    orbitDirection,
    annotations: spatialAnnotationsFromPayload(payload),
  });
}
