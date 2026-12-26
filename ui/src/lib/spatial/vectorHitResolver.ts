/**
 * Vector hit resolution helpers for MapLibre vector inspector & Set-as-AOI.
 *
 * MapLibre's `queryRenderedFeatures` returns vector-tile geometries that are
 * clipped to tile boundaries and simplified at the current zoom level. Before
 * handing a clicked polygon to `Set as AOI` (or displaying its geometry type),
 * resolve the hit back to the original unclipped GeoJSON source feature.
 */

export const VECTOR_FEATURE_INDEX_PROP = "__eostage_feature_idx";

export interface OriginalGeoJsonFeature {
  id?: unknown;
  properties: Record<string, unknown>;
  geometry: Record<string, unknown>;
}

export interface VectorLayerHitSource {
  id: string;
  title?: string;
  geojson?: unknown;
}

export interface ResolvedVectorLayerMatch {
  layerId: string;
  title: string;
  rawGeoJson?: unknown;
}

export interface VectorRenderedHitLike {
  id?: unknown;
  properties?: unknown;
  geometry?: unknown;
}

export function normalizeVectorFeatureProps(raw: unknown): Record<string, unknown> {
  return raw && typeof raw === "object" && !Array.isArray(raw)
    ? (raw as Record<string, unknown>)
    : {};
}

export function stripInternalVectorFeatureProps(
  props: Record<string, unknown>,
): Record<string, unknown> {
  if (!(VECTOR_FEATURE_INDEX_PROP in props)) return props;
  const cleaned: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(props)) {
    if (key === VECTOR_FEATURE_INDEX_PROP) continue;
    cleaned[key] = value;
  }
  return cleaned;
}

const VECTOR_LAYER_SUFFIXES = ["-fill", "-outline", "-line", "-point", "-circle"] as const;

export function matchesVectorLayerId(mapLayerId: string, baseId: string): boolean {
  if (mapLayerId === baseId) return true;
  for (const suffix of VECTOR_LAYER_SUFFIXES) {
    if (mapLayerId === `${baseId}${suffix}`) return true;
  }
  return false;
}

export function findMatchingVectorLayerSource<T extends VectorLayerHitSource>(
  mapLayerId: string,
  prefix: string,
  layers: readonly T[] | undefined,
): T | undefined {
  if (!layers || layers.length === 0) return undefined;
  // Prefer an exact base-ID match first so an ID like "foo-outline" does not
  // collide with the "-outline" sub-layer of a separate layer named "foo".
  const exact = layers.find((layer) => mapLayerId === `${prefix}${layer.id}`);
  if (exact) return exact;
  return layers.find((layer) => matchesVectorLayerId(mapLayerId, `${prefix}${layer.id}`));
}

/**
 * Extracts original features preserving the exact 0-based index order produced
 * by `normalizeVectorGeoJson` so `__eostage_feature_idx` lookups are O(1).
 */
export function extractOriginalGeoJsonFeatures(
  raw: unknown,
): Array<OriginalGeoJsonFeature | null> {
  if (!raw || typeof raw !== "object") return [];
  const obj = raw as Record<string, unknown>;
  if (obj.type === "FeatureCollection" && Array.isArray(obj.features)) {
    return obj.features.map((item) => {
      if (!item || typeof item !== "object") return null;
      const feat = item as Record<string, unknown>;
      if (!feat.geometry || typeof feat.geometry !== "object") return null;
      return {
        id: feat.id,
        properties: normalizeVectorFeatureProps(feat.properties),
        geometry: feat.geometry as Record<string, unknown>,
      };
    });
  }
  if (obj.type === "Feature" && obj.geometry && typeof obj.geometry === "object") {
    return [
      {
        id: obj.id,
        properties: normalizeVectorFeatureProps(obj.properties),
        geometry: obj.geometry as Record<string, unknown>,
      },
    ];
  }
  if (typeof obj.type === "string" && ("coordinates" in obj || "geometries" in obj)) {
    return [
      {
        properties: {},
        geometry: obj,
      },
    ];
  }
  return [];
}

function geometryFamily(type: unknown): "polygon" | "line" | "point" | "other" | null {
  if (typeof type !== "string") return null;
  if (type === "Polygon" || type === "MultiPolygon") return "polygon";
  if (type === "LineString" || type === "MultiLineString") return "line";
  if (type === "Point" || type === "MultiPoint") return "point";
  return "other";
}

function getUserEntries(props: Record<string, unknown>): Array<[string, unknown]> {
  return Object.entries(props).filter(
    ([key, value]) => !key.startsWith("__") && value !== undefined,
  );
}

function propertyValueMatches(origVal: unknown, hitVal: unknown): boolean {
  if (Object.is(origVal, hitVal)) return true;
  if (origVal == null && hitVal == null) return true;
  if (typeof origVal === "object" && origVal !== null && typeof hitVal === "string") {
    try {
      return JSON.stringify(origVal) === hitVal;
    } catch {
      return false;
    }
  }
  if (typeof origVal === "number" && typeof hitVal === "number") {
    return Math.abs(origVal - hitVal) <= 1e-9;
  }
  return false;
}

function userPropertiesMatch(
  origProps: Record<string, unknown>,
  hitUserEntries: readonly [string, unknown][],
): boolean {
  const origEntries = getUserEntries(origProps);
  if (origEntries.length !== hitUserEntries.length) return false;
  for (const [key, hitVal] of hitUserEntries) {
    if (!(key in origProps)) return false;
    if (!propertyValueMatches(origProps[key], hitVal)) return false;
  }
  return true;
}

function pointInRing(lon: number, lat: number, ring: unknown): boolean {
  if (!Array.isArray(ring) || ring.length < 3) return false;
  let inside = false;
  for (let i = 0, j = ring.length - 1; i < ring.length; j = i++) {
    const pi = ring[i];
    const pj = ring[j];
    if (!Array.isArray(pi) || !Array.isArray(pj) || pi.length < 2 || pj.length < 2) continue;
    const xi = Number(pi[0]);
    const yi = Number(pi[1]);
    const xj = Number(pj[0]);
    const yj = Number(pj[1]);
    if (
      !Number.isFinite(xi) ||
      !Number.isFinite(yi) ||
      !Number.isFinite(xj) ||
      !Number.isFinite(yj)
    ) {
      continue;
    }
    const intersects =
      (yi > lat) !== (yj > lat) && lon < ((xj - xi) * (lat - yi)) / (yj - yi) + xi;
    if (intersects) inside = !inside;
  }
  return inside;
}

function pointInPolygonRings(lon: number, lat: number, rings: unknown): boolean {
  if (!Array.isArray(rings) || rings.length === 0) return false;
  if (!pointInRing(lon, lat, rings[0])) return false;
  for (let h = 1; h < rings.length; h += 1) {
    if (pointInRing(lon, lat, rings[h])) return false;
  }
  return true;
}

function pointInGeometry(coord: readonly [number, number], geom: Record<string, unknown>): boolean {
  const [lon, lat] = coord;
  const candidateLons = [lon, lon + 360, lon - 360];
  if (geom.type === "Polygon") {
    return candidateLons.some((x) => pointInPolygonRings(x, lat, geom.coordinates));
  }
  if (geom.type === "MultiPolygon" && Array.isArray(geom.coordinates)) {
    return geom.coordinates.some((poly) =>
      candidateLons.some((x) => pointInPolygonRings(x, lat, poly)),
    );
  }
  if (geom.type === "GeometryCollection" && Array.isArray(geom.geometries)) {
    return geom.geometries.some(
      (child) =>
        child && typeof child === "object" && pointInGeometry(coord, child as Record<string, unknown>),
    );
  }
  return false;
}

function computeGeometryBbox(
  geom: Record<string, unknown>,
): [number, number, number, number] | null {
  let west = Infinity;
  let south = Infinity;
  let east = -Infinity;
  let north = -Infinity;

  const walkCoords = (node: unknown) => {
    if (!Array.isArray(node)) return;
    if (node.length >= 2 && typeof node[0] === "number" && typeof node[1] === "number") {
      const x = node[0];
      const y = node[1];
      if (Number.isFinite(x) && Number.isFinite(y)) {
        if (x < west) west = x;
        if (x > east) east = x;
        if (y < south) south = y;
        if (y > north) north = y;
      }
      return;
    }
    for (const child of node) walkCoords(child);
  };

  if (geom.type === "GeometryCollection" && Array.isArray(geom.geometries)) {
    for (const child of geom.geometries) {
      if (child && typeof child === "object") {
        walkCoords((child as Record<string, unknown>).coordinates);
      }
    }
  } else {
    walkCoords(geom.coordinates);
  }

  if (!Number.isFinite(west) || !Number.isFinite(south) || !Number.isFinite(east) || !Number.isFinite(north)) {
    return null;
  }
  return [west, south, east, north];
}

function pickBestSpatialMatch(
  candidates: readonly OriginalGeoJsonFeature[],
  clickCoord?: readonly [number, number],
): OriginalGeoJsonFeature | null {
  if (candidates.length === 0) return null;
  if (candidates.length === 1) return candidates[0]!;
  if (!clickCoord || !Number.isFinite(clickCoord[0]) || !Number.isFinite(clickCoord[1])) {
    return null;
  }

  const polygonHits = candidates.filter((feat) => pointInGeometry(clickCoord, feat.geometry));
  if (polygonHits.length === 1) return polygonHits[0]!;
  const pool = polygonHits.length > 1 ? polygonHits : candidates;

  const [lon, lat] = clickCoord;
  const eps = 1e-4;
  let best: OriginalGeoJsonFeature | null = null;
  let bestArea = Infinity;
  for (const feat of pool) {
    const bbox = computeGeometryBbox(feat.geometry);
    if (!bbox) continue;
    const [west, south, east, north] = bbox;
    const inLon =
      (lon >= west - eps && lon <= east + eps) ||
      (lon + 360 >= west - eps && lon + 360 <= east + eps) ||
      (lon - 360 >= west - eps && lon - 360 <= east + eps);
    const inLat = lat >= south - eps && lat <= north + eps;
    if (!inLon || !inLat) continue;
    const area = Math.max(0, east - west) * Math.max(0, north - south);
    if (area < bestArea) {
      bestArea = area;
      best = feat;
    }
  }
  return best ?? (polygonHits.length > 0 ? polygonHits[0]! : null);
}

/**
 * Resolves a MapLibre `queryRenderedFeatures` hit back to its original
 * unclipped source feature from `rawGeoJson`.
 */
export function resolveOriginalVectorFeature(
  rawGeoJson: unknown,
  hit: VectorRenderedHitLike,
  clickCoord?: readonly [number, number],
): OriginalGeoJsonFeature | null {
  const indexedFeatures = extractOriginalGeoJsonFeatures(rawGeoJson);
  if (indexedFeatures.length === 0) return null;

  const hitProps = normalizeVectorFeatureProps(hit?.properties);

  // Tier 1: O(1) deterministic match via stamped feature index.
  const rawIndex = hitProps[VECTOR_FEATURE_INDEX_PROP];
  const parsedIndex =
    typeof rawIndex === "number"
      ? rawIndex
      : typeof rawIndex === "string" && /^\d+$/.test(rawIndex)
        ? Number(rawIndex)
        : -1;
  if (Number.isInteger(parsedIndex) && parsedIndex >= 0 && parsedIndex < indexedFeatures.length) {
    const exactByIndex = indexedFeatures[parsedIndex];
    if (exactByIndex) return exactByIndex;
  }

  let candidates = indexedFeatures.filter(
    (feat): feat is OriginalGeoJsonFeature => feat !== null,
  );
  if (candidates.length === 0) return null;

  const hitFamily = geometryFamily(
    hit?.geometry && typeof hit.geometry === "object"
      ? (hit.geometry as Record<string, unknown>).type
      : undefined,
  );

  // Tier 2: Exact feature id match.
  if (hit?.id !== undefined && hit?.id !== null && hit?.id !== "") {
    const hitIdStr = String(hit.id);
    const byId = candidates.filter(
      (feat) => feat.id !== undefined && feat.id !== null && String(feat.id) === hitIdStr,
    );
    if (byId.length === 1) return byId[0]!;
    if (byId.length > 1) candidates = byId;
  }

  // Tier 3: User property match (excluding internal `__` keys).
  const hitUserEntries = getUserEntries(hitProps);
  if (hitUserEntries.length > 0) {
    const byProps = candidates.filter((feat) => userPropertiesMatch(feat.properties, hitUserEntries));
    if (byProps.length === 1) return byProps[0]!;
    if (byProps.length > 1) candidates = byProps;
    else if (candidates.length > 1) {
      // Multi-feature source where no feature shares the hit's properties:
      // still allow geometry-family + spatial matching below, or fall back safely.
      const spatialOnly = pickBestSpatialMatch(
        hitFamily
          ? candidates.filter((feat) => geometryFamily(feat.geometry.type) === hitFamily)
          : candidates,
        clickCoord,
      );
      return spatialOnly;
    }
  }

  // Tier 4: Single-feature source or geometry-family + spatial tie-breaker.
  if (candidates.length === 1) {
    const only = candidates[0]!;
    if (!hitFamily || geometryFamily(only.geometry.type) === hitFamily) {
      return only;
    }
    return only;
  }

  if (hitFamily) {
    const sameFamily = candidates.filter((feat) => geometryFamily(feat.geometry.type) === hitFamily);
    if (sameFamily.length === 1) return sameFamily[0]!;
    if (sameFamily.length > 1) candidates = sameFamily;
  }

  return pickBestSpatialMatch(candidates, clickCoord);
}
