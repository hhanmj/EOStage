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

export type InsarRunStageFailureStage = "workspace_prepare" | "troposphere_corrections";

export interface InsarRunStageFailure {
  stage: InsarRunStageFailureStage;
  cancelled?: boolean;
}

export type InsarEffectiveRunState = "idle" | "running" | "completed" | "failed" | "cancelled";

/**
 * Single source of truth for the Step 04 run outcome. Local post-processing
 * failures (`runStageFailure`) and user cancellation (`runCancelled`) always
 * win over a stale on-disk `pipelineStatus.state === "completed"`, so the
 * header badge, timeline and workflow rail can never show a fake green 7/7.
 */
export function resolveInsarEffectiveRunState(input: {
  runningPipeline: boolean;
  pipelineState: string | null | undefined;
  runStageFailure: InsarRunStageFailure | null;
  runCancelled: boolean;
}): InsarEffectiveRunState {
  if (input.runningPipeline) return "running";
  if (input.runCancelled || input.pipelineState === "cancelled") return "cancelled";
  if (input.runStageFailure !== null || input.pipelineState === "failed") return "failed";
  if (input.pipelineState === "completed") return "completed";
  return "idle";
}
