/**
 * 3D globe camera & zoom configuration tuned for a smooth Google-Earth-like feel,
 * decoupled from 2D Leaflet zoom rates and step sizes.
 */

/**
 * MapLibre defaults `bearingSnap` to 7°, which auto-resets small bearings
 * back to 0° North whenever any wheel zoom, pinch, or pan gesture finishes.
 * Disabling north-snapping (0°) eliminates slight bearing auto-reset in 3D mode.
 */
export const GLOBE_MAP_BEARING_SNAP_DEG = 0;

export const GLOBE_ZOOM_CONFIG = {
  /** Mouse-wheel zoom rate (MapLibre default is 1/450; lower = gentler steps). */
  wheelZoomRate: 1 / 900,
  /** Trackpad two-finger scroll & ctrl+wheel pinch rate (MapLibre default is 1/100). */
  trackpadZoomRate: 1 / 220,
  /** Touch two-finger pinch zoom rate (MapLibre default is 1). */
  touchZoomRate: 0.45,
  /** Zoom-level delta per top-left +/- button click (2D Leaflet uses 1.0). */
  buttonStep: 0.5,
  /** Easing duration (ms) for +/- button zoom transitions in 3D mode. */
  buttonDurationMs: 580,
  /** Minimum/maximum zoom bounds matching WorkbenchGlobeMap's MapLibre config. */
  minZoom: 0,
  maxZoom: 18,
} as const;

export interface PendingButtonZoom {
  zoom: number;
  expiresAt: number;
}

export interface GlobeZoomHandlerTarget {
  scrollZoom?: {
    setWheelZoomRate?: (rate: number) => void;
    setZoomRate?: (rate: number) => void;
  };
  touchZoomRotate?: {
    setZoomRate?: (rate?: number) => void;
  };
}

export function easeOutCubic(t: number): number {
  const clamped = Math.max(0, Math.min(1, t));
  return 1 - (1 - clamped) ** 3;
}

/**
 * Computes the next clamped target zoom for 3D +/- button clicks, accumulating
 * rapid repeated clicks seamlessly while an easing transition is still in flight.
 */
export function computeGlobeButtonTargetZoom(options: {
  currentZoom: number;
  direction: 1 | -1;
  pendingTarget?: PendingButtonZoom | null;
  nowMs?: number;
  step?: number;
  minZoom?: number;
  maxZoom?: number;
}): number {
  const {
    currentZoom,
    direction,
    pendingTarget = null,
    nowMs = Date.now(),
    step = GLOBE_ZOOM_CONFIG.buttonStep,
    minZoom = GLOBE_ZOOM_CONFIG.minZoom,
    maxZoom = GLOBE_ZOOM_CONFIG.maxZoom,
  } = options;
  const baseZoom =
    pendingTarget && nowMs < pendingTarget.expiresAt
      ? pendingTarget.zoom
      : currentZoom;
  const rawTarget = baseZoom + direction * step;
  return Math.max(minZoom, Math.min(maxZoom, rawTarget));
}

export function configureGlobeZoomHandlers(map: GlobeZoomHandlerTarget): void {
  map.scrollZoom?.setWheelZoomRate?.(GLOBE_ZOOM_CONFIG.wheelZoomRate);
  map.scrollZoom?.setZoomRate?.(GLOBE_ZOOM_CONFIG.trackpadZoomRate);
  map.touchZoomRotate?.setZoomRate?.(GLOBE_ZOOM_CONFIG.touchZoomRate);
}
