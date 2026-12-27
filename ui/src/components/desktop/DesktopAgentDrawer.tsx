import type { Bbox, SceneRow } from "@/lib/bridge";

/**
 * Spatial artifacts handed off by the Agent runtime to the map workbench.
 * The legacy not-connected placeholder drawer was removed in Phase 1 of the
 * InSAR workbench cleanup; only the artifact contract stays.
 */
export interface InterferometricPairPreview {
  direction: "升轨" | "降轨";
  track: number;
  primaryDate: string;
  secondaryDate: string;
  bperp: number;
  btemp: number;
  coherenceEstimate: number;
}

export type ArtifactSource = "demo" | "agent_runtime" | "catalogue";

export interface AgentSpatialArtifact {
  aoiName: string;
  bbox: Bbox;
  recommendedSensor: string;
  recommendedOrbit: "ascending" | "descending" | "both";
  matchedCount: number;
  recommendedPairsCount: number;
  interferometricPairs?: InterferometricPairPreview[];
  recommendedDem?: string;
  recommendedOrbitProduct?: string;
  suggestedScenes?: SceneRow[];
  source: ArtifactSource;
}
