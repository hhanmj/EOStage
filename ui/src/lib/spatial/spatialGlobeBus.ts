import type { SarDistortionAnalysisResult } from "../desktopShellBridge.ts";

export type StageAnnotationCategory =
  | "epicenter"
  | "hazard"
  | "station"
  | "hotspot"
  | "info";

export type StageAnnotation = {
  id?: string;
  lng: number;
  lat: number;
  title: string;
  detail?: string;
  category?: StageAnnotationCategory;
};

export type SpatialGlobeCommandScope = {
  sessionId?: string | null;
  runId?: string | null;
};

export type SpatialGlobeCommand =
  | {
      type: "set_view";
      sessionId?: string | null;
      runId?: string | null;
      projection?: "globe" | "mercator";
      terrain3d?: boolean;
      satellitesLive?: boolean;
      pitchDeg?: number;
      bearingDeg?: number;
      zoom?: number;
      orbitTour?: boolean;
      simTimeMs?: number;
      bbox?: [number, number, number, number];
      orbitDirection?: "ascending" | "descending" | "both";
      annotations?: StageAnnotation[];
    }
  | {
      type: "attach_overlay";
      sessionId?: string | null;
      runId?: string | null;
      overlayId: string;
      bbox?: [number, number, number, number];
      orbitDirection?: "ascending" | "descending" | "both";
      recommendedOrbit?: "ascending" | "descending" | null;
      summaryZh?: string | null;
      result?: SarDistortionAnalysisResult;
    };

type Listener = (cmd: SpatialGlobeCommand) => void;

const listeners = new Set<Listener>();
const pendingCommands: SpatialGlobeCommand[] = [];
const overlayCache = new Map<string, SarDistortionAnalysisResult>();
let latestOverlay: SarDistortionAnalysisResult | null = null;
const latestAnnotations = new Map<string | null, StageAnnotation[]>();
const MAX_PENDING_COMMANDS = 16;

export function cacheSpatialOverlay(result: SarDistortionAnalysisResult): void {
  if (!result || !result.overlay_id) return;
  overlayCache.set(result.overlay_id, result);
  latestOverlay = result;
  if (overlayCache.size > 16) {
    const oldest = overlayCache.keys().next().value;
    if (oldest) overlayCache.delete(oldest);
  }
}

export function getCachedSpatialOverlay(overlayId: string): SarDistortionAnalysisResult | null {
  return overlayCache.get(overlayId) ?? null;
}

export function getLatestSpatialOverlay(): SarDistortionAnalysisResult | null {
  return latestOverlay;
}

export function getLatestStageAnnotations(sessionId?: string | null): StageAnnotation[] {
  return latestAnnotations.get(sessionId ?? null) ?? [];
}

export function hasLatestStageAnnotations(sessionId?: string | null): boolean {
  return latestAnnotations.has(sessionId ?? null);
}

export function publishSpatialGlobeCommand(cmd: SpatialGlobeCommand): void {
  if (cmd.type === "attach_overlay" && cmd.result) {
    cacheSpatialOverlay(cmd.result);
  }
  if (cmd.type === "set_view" && Array.isArray(cmd.annotations)) {
    latestAnnotations.set(cmd.sessionId ?? null, cmd.annotations.slice(0, 12));
    if (latestAnnotations.size > 8) {
      const oldest = latestAnnotations.keys().next().value;
      if (oldest !== undefined) latestAnnotations.delete(oldest);
    }
  }
  if (listeners.size === 0) {
    pendingCommands.push(cmd);
    if (pendingCommands.length > MAX_PENDING_COMMANDS) {
      pendingCommands.shift();
    }
    return;
  }
  for (const listener of listeners) {
    listener(cmd);
  }
}

function commandMatchesScope(
  cmd: SpatialGlobeCommand,
  scope?: SpatialGlobeCommandScope
): boolean {
  if (!cmd.sessionId) return true;
  return Boolean(scope?.sessionId && scope.sessionId === cmd.sessionId);
}

export function subscribeSpatialGlobeCommands(
  listener: Listener,
  scope?: SpatialGlobeCommandScope
): () => void {
  const scopedListener: Listener = (cmd) => {
    if (commandMatchesScope(cmd, scope)) listener(cmd);
  };
  listeners.add(scopedListener);
  if (pendingCommands.length > 0) {
    const queued = pendingCommands.splice(0, pendingCommands.length);
    for (const cmd of queued) {
      if (commandMatchesScope(cmd, scope)) {
        listener(cmd);
      } else {
        pendingCommands.push(cmd);
      }
    }
  }
  return () => {
    listeners.delete(scopedListener);
  };
}

export function resetSpatialGlobeBusForTest(): void {
  listeners.clear();
  pendingCommands.length = 0;
  overlayCache.clear();
  latestOverlay = null;
  latestAnnotations.clear();
}
