const EARTH_CIRCUMFERENCE_METERS = 40_075_016.686;
const EARTH_MEAN_RADIUS_METERS = 6_371_008.8;
const DEG_TO_RAD = Math.PI / 180;

export function metersPerPixel(latitude: number, zoom: number, tileSize = 256): number {
  const clampedLatitude = Math.max(-85.05112878, Math.min(85.05112878, latitude));
  const safeTileSize = Number.isFinite(tileSize) && tileSize > 0 ? tileSize : 256;
  return EARTH_CIRCUMFERENCE_METERS * Math.cos(clampedLatitude * DEG_TO_RAD)
    / (safeTileSize * 2 ** Math.max(0, zoom));
}

export function haversineDistanceMeters(
  a: readonly [number, number],
  b: readonly [number, number],
): number {
  const [lon1, lat1] = a;
  const [lon2, lat2] = b;
  if (![lon1, lat1, lon2, lat2].every(Number.isFinite)) return Number.NaN;
  const dLat = (lat2 - lat1) * DEG_TO_RAD;
  const dLon = (lon2 - lon1) * DEG_TO_RAD;
  const rLat1 = lat1 * DEG_TO_RAD;
  const rLat2 = lat2 * DEG_TO_RAD;
  const sinHalfLat = Math.sin(dLat / 2);
  const sinHalfLon = Math.sin(dLon / 2);
  const h = sinHalfLat * sinHalfLat + Math.cos(rLat1) * Math.cos(rLat2) * sinHalfLon * sinHalfLon;
  return 2 * EARTH_MEAN_RADIUS_METERS * Math.asin(Math.min(1, Math.sqrt(Math.max(0, h))));
}

function isValidLngLat(coord: readonly [number, number] | null | undefined): coord is readonly [number, number] {
  return Boolean(
    coord
    && Number.isFinite(coord[0])
    && Number.isFinite(coord[1])
    && Math.abs(coord[1]) <= 90,
  );
}

/**
 * Samples two horizontal screen points near viewport center via MapLibre `unproject`
 * and computes geodesic ground meters-per-pixel, falling back to 512px Mercator scale
 * if viewport dimensions are empty or samples fall off-globe.
 */
export function sampleMapLibreMetersPerPixel(options: {
  width: number;
  height: number;
  unproject: (point: [number, number]) => readonly [number, number] | { lng: number; lat: number } | null | undefined;
  fallbackLatitude: number;
  fallbackZoom: number;
}): number {
  const { width, height, unproject, fallbackLatitude, fallbackZoom } = options;
  if (Number.isFinite(width) && Number.isFinite(height) && width > 2 && height > 2) {
    const cx = width / 2;
    const cy = height / 2;
    const candidateHalfSpans = [
      Math.min(50, width * 0.05),
      Math.min(10, width * 0.015),
    ].filter((span, index, list) => span >= 1 && (index === 0 || span < list[index - 1]! - 0.5));

    const normalizePoint = (point: [number, number]): readonly [number, number] | null => {
      try {
        const raw = unproject(point);
        if (!raw) return null;
        const tuple: readonly [number, number] = Array.isArray(raw)
          ? [Number(raw[0]), Number(raw[1])]
          : [Number((raw as { lng: number; lat: number }).lng), Number((raw as { lng: number; lat: number }).lat)];
        return isValidLngLat(tuple) ? tuple : null;
      } catch {
        return null;
      }
    };

    for (const halfSpan of candidateHalfSpans) {
      const left = normalizePoint([cx - halfSpan, cy]);
      const right = normalizePoint([cx + halfSpan, cy]);
      if (!left || !right) continue;
      const distanceMeters = haversineDistanceMeters(left, right);
      const resolution = distanceMeters / (halfSpan * 2);
      if (Number.isFinite(resolution) && resolution > 0) {
        return resolution;
      }
    }
  }
  return metersPerPixel(fallbackLatitude, fallbackZoom, 512);
}

export function resolveMetricScale(resolution: number, maxWidthPx = 88): { widthPx: number; label: string } {
  if (!Number.isFinite(resolution) || resolution <= 0) return { widthPx: 0, label: "—" };
  const maxMeters = resolution * maxWidthPx;
  const magnitude = 10 ** Math.floor(Math.log10(maxMeters));
  const normalized = maxMeters / magnitude;
  const nice = normalized >= 5 ? 5 : normalized >= 2 ? 2 : 1;
  const meters = nice * magnitude;
  const widthPx = Math.max(1, Math.round(meters / resolution));
  const label = meters >= 1000
    ? `${Number((meters / 1000).toFixed(meters >= 100_000 ? 0 : 1))} km`
    : `${Math.round(meters)} m`;
  return { widthPx, label };
}
