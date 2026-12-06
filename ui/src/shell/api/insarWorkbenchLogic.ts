import type { SceneRow } from "./types.ts";
import type {
  Hyp3NewJobRequest,
  InsarGammaJobParameters,
} from "./hyp3.ts";

export type InSarPreset = "quick" | "standard";

export interface InSarJobSettings {
  looks: string;
  applyWaterMask: boolean;
  phaseFilter: number;
  includeDem: boolean;
  includeIncMap: boolean;
  includeLookVectors: boolean;
  includeLosDisplacement: boolean;
  includeDisplacementMaps: boolean;
  includeWrappedPhase: boolean;
}

export const INSAR_PRESETS: Record<InSarPreset, InSarJobSettings> = {
  quick: {
    looks: "10x2",
    applyWaterMask: false,
    phaseFilter: 0.6,
    includeDem: false,
    includeIncMap: false,
    includeLookVectors: false,
    includeLosDisplacement: false,
    includeDisplacementMaps: false,
    includeWrappedPhase: false,
  },
  standard: {
    looks: "20x4",
    applyWaterMask: true,
    phaseFilter: 0.6,
    includeDem: true,
    includeIncMap: true,
    includeLookVectors: true,
    includeLosDisplacement: true,
    includeDisplacementMaps: false,
    includeWrappedPhase: false,
  },
};

export function normalizeGranule(raw: string): string {
  return raw
    .trim()
    .replace(/\.zip$/i, "")
    .replace(/\.safe$/i, "");
}

export function isSentinel1Granule(raw: string): boolean {
  const granule = normalizeGranule(raw);
  return (
    /^S1[A-Z]?_/i.test(granule) &&
    /20\d{6}/.test(granule) &&
    /(?:SLC|BURST)/i.test(granule)
  );
}

export function extractSentinel1Granules(scenes: readonly SceneRow[]): string[] {
  const granules: string[] = [];
  const seen = new Set<string>();
  for (const scene of scenes) {
    const raw = scene.scene_id || scene.file_name || "";
    const granule = normalizeGranule(raw);
    if (!isSentinel1Granule(granule) || seen.has(granule)) continue;
    seen.add(granule);
    granules.push(granule);
  }
  return granules;
}

export function buildReferencePairs(
  granules: readonly string[],
  referenceGranule: string,
): Array<[string, string]> {
  return granules
    .filter((granule) => granule !== referenceGranule)
    .map((granule) => [referenceGranule, granule] as [string, string]);
}

export function granuleDate(granule: string): string {
  return granule.match(/20\d{6}/)?.[0] ?? "pair";
}

export function pairLabel(pair: readonly [string, string]): string {
  return `${granuleDate(pair[0])} → ${granuleDate(pair[1])}`;
}

export function batchSlug(raw: string): string {
  const slug = raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 80);
  return slug || "insar-batch";
}

export function buildHyp3Jobs(options: {
  batchName: string;
  pairs: ReadonlyArray<readonly [string, string]>;
  settings: InSarJobSettings;
}): Hyp3NewJobRequest[] {
  const { batchName, pairs, settings } = options;
  return pairs.map(([reference, secondary]) => {
    const name = `${batchSlug(batchName)}-${granuleDate(reference)}-${granuleDate(secondary)}`;
    if (reference.includes("-BURST") || secondary.includes("-BURST")) {
      if (!reference.includes("-BURST") || !secondary.includes("-BURST")) {
        throw new Error("Cannot mix Sentinel-1 Burst and SLC granules in one interferometric pair.");
      }
      return {
        job_type: "INSAR_ISCE_BURST",
        name,
        job_parameters: {
          granules: [reference, secondary],
          looks: settings.looks,
          apply_water_mask: settings.applyWaterMask,
        },
      };
    }
    const parameters: InsarGammaJobParameters = {
      granules: [reference, secondary],
      looks: settings.looks,
      phase_filter_parameter: settings.phaseFilter,
      include_dem: settings.includeDem,
      include_inc_map: settings.includeIncMap,
      include_look_vectors: settings.includeLookVectors,
      include_los_displacement: settings.includeLosDisplacement,
      include_displacement_maps: settings.includeDisplacementMaps,
      include_wrapped_phase: settings.includeWrappedPhase,
      apply_water_mask: settings.applyWaterMask,
    };
    return {
      job_type: "INSAR_GAMMA",
      name,
      job_parameters: parameters,
    };
  });
}
