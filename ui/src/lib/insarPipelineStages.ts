import type { MessageKey } from "@/i18n/types";

/**
 * Honest display order of the local MintPy SBAS run performed by the InSAR
 * workbench. The Rust backend persists five canonical MintPy stages
 * (`load_data` → `invert_network`); the workbench additionally prepares the
 * workspace before the run and applies the selected troposphere / phase
 * correction after it, so the UI shows seven truthful stages.
 */
export const INSAR_PIPELINE_DISPLAY_STAGES = [
  { key: "workspace_prepare", labelKey: "panels.hyp3.pipelineStepWorkspacePrepare" },
  { key: "load_data", labelKey: "panels.hyp3.pipelineStepLoadData" },
  { key: "modify_network", labelKey: "panels.hyp3.pipelineStepModifyNetwork" },
  { key: "reference_point", labelKey: "panels.hyp3.pipelineStepReferencePoint" },
  { key: "correct_unwrap_error", labelKey: "panels.hyp3.pipelineStepUnwrapError" },
  { key: "invert_network", labelKey: "panels.hyp3.pipelineStepInvertNetwork" },
  { key: "troposphere_corrections", labelKey: "panels.hyp3.pipelineStepTroposphere" },
] as const satisfies ReadonlyArray<{ key: string; labelKey: MessageKey }>;

export const INSAR_PIPELINE_DISPLAY_STAGE_COUNT = INSAR_PIPELINE_DISPLAY_STAGES.length;

export type InsarPipelineDisplayStageKey = (typeof INSAR_PIPELINE_DISPLAY_STAGES)[number]["key"];