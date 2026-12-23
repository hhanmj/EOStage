import type { Bbox } from "@/lib/bridge";

/**
 * Checks whether a bbox has finite ordered latitude bounds and valid longitudes,
 * including antimeridian-crossing bboxes where `west > east`.
 */
export function isValidFiniteBbox(bbox: Bbox | null | undefined): bbox is Bbox {
  if (!bbox) return false;
  const { west, south, east, north } = bbox;
  if (![west, south, east, north].every(Number.isFinite)) return false;
  if (south >= north || south < -90 || north > 90) return false;
  if (west < -180 || west > 180 || east < -180 || east > 180) return false;
  return west !== east;
}

function normalizeLonInterval(bbox: Bbox): { w: number; e: number; span: number } {
  const span = bbox.east >= bbox.west ? bbox.east - bbox.west : bbox.east + 360 - bbox.west;
  return { w: bbox.west, e: bbox.west + span, span };
}

/**
 * Checks whether two bboxes represent essentially the same region
 * (handling minor coordinate rounding differences and antimeridian crossing).
 */
export function bboxesMatchClosely(
  a: Bbox | null | undefined,
  b: Bbox | null | undefined
): boolean {
  if (!isValidFiniteBbox(a) || !isValidFiniteBbox(b)) return false;

  const ia = normalizeLonInterval(a);
  const ibRaw = normalizeLonInterval(b);
  // Align b's longitudinal interval to the closest world copy relative to a.
  const candidates = [ibRaw.w, ibRaw.w + 360, ibRaw.w - 360];
  const centerA = ia.w + ia.span / 2;
  let bestW = ibRaw.w;
  let bestDist = Infinity;
  for (const cw of candidates) {
    const dist = Math.abs(cw + ibRaw.span / 2 - centerA);
    if (dist < bestDist) {
      bestDist = dist;
      bestW = cw;
    }
  }
  const ib = { w: bestW, e: bestW + ibRaw.span, span: ibRaw.span };

  const minSpanLon = Math.min(ia.span, ib.span);
  const minSpanLat = Math.min(a.north - a.south, b.north - b.south);
  const tolLon = Math.min(0.02, minSpanLon * 0.05);
  const tolLat = Math.min(0.02, minSpanLat * 0.05);
  if (
    Math.abs(ia.w - ib.w) <= tolLon &&
    Math.abs(ia.e - ib.e) <= tolLon &&
    Math.abs(a.south - b.south) <= tolLat &&
    Math.abs(a.north - b.north) <= tolLat
  ) {
    return true;
  }

  const interW = Math.max(0, Math.min(ia.e, ib.e) - Math.max(ia.w, ib.w));
  const interH = Math.max(0, Math.min(a.north, b.north) - Math.max(a.south, b.south));
  const interArea = interW * interH;
  if (interArea <= 0) return false;
  const areaA = ia.span * (a.north - a.south);
  const areaB = ib.span * (b.north - b.south);
  const unionArea = areaA + areaB - interArea;
  return unionArea > 0 && interArea / unionArea >= 0.85;
}

function unwrapGeometryObject(raw: unknown): Record<string, unknown> | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  if (obj.type === "Feature" && obj.geometry && typeof obj.geometry === "object") {
    return obj.geometry as Record<string, unknown>;
  }
  if (obj.type === "FeatureCollection" && Array.isArray(obj.features)) {
    if (obj.features.length > 1) {
      return obj;
    }
    const first = obj.features[0];
    if (first && typeof first === "object") {
      const geom = (first as Record<string, unknown>).geometry;
      if (geom && typeof geom === "object") return geom as Record<string, unknown>;
    }
    return null;
  }
  return obj;
}

function isAxisAlignedRectRing(ring: unknown): boolean {
  if (!Array.isArray(ring) || ring.length < 4 || ring.length > 5) return false;
  const pts: Array<[number, number]> = [];
  for (const coord of ring) {
    if (!Array.isArray(coord) || coord.length < 2) return false;
    const x = Number(coord[0]);
    const y = Number(coord[1]);
    if (!Number.isFinite(x) || !Number.isFinite(y)) return false;
    pts.push([x, y]);
  }
  const unique = new Set(pts.map(([x, y]) => `${x.toFixed(6)},${y.toFixed(6)}`));
  if (unique.size !== 4) return false;
  const xs = new Set(pts.map(([x]) => x.toFixed(6)));
  const ys = new Set(pts.map(([, y]) => y.toFixed(6)));
  return xs.size === 2 && ys.size === 2;
}

/**
 * Returns true when the geometry represents real polygon boundaries rather than
 * a single coarse 4-corner axis-aligned bounding-box rectangle.
 */
export function isRealNonRectangularPolygon(raw: unknown): boolean {
  const geom = unwrapGeometryObject(raw);
  if (!geom) return false;
  const type = geom.type;
  if (type === "MultiPolygon") {
    const coords = geom.coordinates;
    if (!Array.isArray(coords) || coords.length === 0) return false;
    if (coords.length > 1) return true;
    const poly = coords[0];
    if (!Array.isArray(poly) || poly.length === 0) return false;
    if (poly.length > 1) return true;
    return !isAxisAlignedRectRing(poly[0]);
  }
  if (type === "Polygon") {
    const rings = geom.coordinates;
    if (!Array.isArray(rings) || rings.length === 0) return false;
    if (rings.length > 1) return true;
    return !isAxisAlignedRectRing(rings[0]);
  }
  if (type === "FeatureCollection" && Array.isArray(geom.features)) {
    return geom.features.length > 0;
  }
  return false;
}

export function buildBboxPolygonGeometry(bbox: Bbox): Record<string, unknown> {
  const eastUnwrapped = bbox.east >= bbox.west ? bbox.east : bbox.east + 360;
  return {
    type: "Polygon",
    coordinates: [
      [
        [bbox.west, bbox.south],
        [eastUnwrapped, bbox.south],
        [eastUnwrapped, bbox.north],
        [bbox.west, bbox.north],
        [bbox.west, bbox.south],
      ],
    ],
  };
}
