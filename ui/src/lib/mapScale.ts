const EARTH_CIRCUMFERENCE_METERS = 40_075_016.686;

export function metersPerPixel(latitude: number, zoom: number): number {
  const clampedLatitude = Math.max(-85.05112878, Math.min(85.05112878, latitude));
  return EARTH_CIRCUMFERENCE_METERS * Math.cos(clampedLatitude * Math.PI / 180)
    / (256 * 2 ** Math.max(0, zoom));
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
