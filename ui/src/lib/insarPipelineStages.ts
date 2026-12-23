import type { MessageKey } from "@/i18n/types";

/**
 * Honest 8-stage display order of the local MintPy SBAS pipeline performed by
 * the InSAR workbench. The Rust backend persists six canonical MintPy stages
 * (`load_data` -> `correct_troposphere`); the workbench additionally prepares
 * the workspace (`probe` + `clip_align`) before the run and applies reversible
 * post-processing + quality gates (`apply_corrections` + `query_result`) after it.
 */
export const INSAR_PIPELINE_DISPLAY_STAGES = [
  {
    key: "workspace_prepare",
    labelKey: "panels.hyp3.pipelineStepWorkspacePrepare",
    shortLabelKey: "panels.hyp3.pipelineShortWorkspacePrepare",
    roleKey: "panels.hyp3.pipelineRoleWorkspacePrepare",
    paramBadge: null,
  },
  {
    key: "load_data",
    labelKey: "panels.hyp3.pipelineStepLoadData",
    shortLabelKey: "panels.hyp3.pipelineShortLoadData",
    roleKey: "panels.hyp3.pipelineRoleLoadData",
    paramBadge: null,
  },
  {
    key: "modify_network",
    labelKey: "panels.hyp3.pipelineStepModifyNetwork",
    shortLabelKey: "panels.hyp3.pipelineShortModifyNetwork",
    roleKey: "panels.hyp3.pipelineRoleModifyNetwork",
    paramBadge: "03",
  },
  {
    key: "reference_point",
    labelKey: "panels.hyp3.pipelineStepReferencePoint",
    shortLabelKey: "panels.hyp3.pipelineShortReferencePoint",
    roleKey: "panels.hyp3.pipelineRoleReferencePoint",
    paramBadge: "04",
  },
  {
    key: "correct_unwrap_error",
    labelKey: "panels.hyp3.pipelineStepUnwrapError",
    shortLabelKey: "panels.hyp3.pipelineShortUnwrapError",
    roleKey: "panels.hyp3.pipelineRoleUnwrapError",
    paramBadge: "05",
  },
  {
    key: "invert_network",
    labelKey: "panels.hyp3.pipelineStepInvertNetwork",
    shortLabelKey: "panels.hyp3.pipelineShortInvertNetwork",
    roleKey: "panels.hyp3.pipelineRoleInvertNetwork",
    paramBadge: null,
  },
  {
    key: "correct_troposphere",
    labelKey: "panels.hyp3.pipelineStepCorrectTroposphere",
    shortLabelKey: "panels.hyp3.pipelineShortCorrectTroposphere",
    roleKey: "panels.hyp3.pipelineRoleCorrectTroposphere",
    paramBadge: "07",
  },
  {
    key: "post_process",
    labelKey: "panels.hyp3.pipelineStepPostProcess",
    shortLabelKey: "panels.hyp3.pipelineShortPostProcess",
    roleKey: "panels.hyp3.pipelineRolePostProcess",
    paramBadge: null,
  },
] as const satisfies ReadonlyArray<{
  key: string;
  labelKey: MessageKey;
  shortLabelKey: MessageKey;
  roleKey: MessageKey;
  paramBadge: string | null;
}>;

export const INSAR_PIPELINE_DISPLAY_STAGE_COUNT = INSAR_PIPELINE_DISPLAY_STAGES.length;

export type InsarPipelineDisplayStageKey = (typeof INSAR_PIPELINE_DISPLAY_STAGES)[number]["key"];

export type InsarRunStageFailureStage = "workspace_prepare" | "post_process";

export interface InsarRunStageFailure {
  stage: InsarRunStageFailureStage;
  cancelled?: boolean;
}

export type InsarEffectiveRunState = "idle" | "running" | "completed" | "failed" | "cancelled";

/**
 * Single source of truth for the Step 04 run outcome. Local post-processing
 * failures (`runStageFailure`) and user cancellation (`runCancelled`) always
 * win over a stale on-disk `pipelineStatus.state === "completed"`, so the
 * header badge, subway strip and workflow rail can never show a fake green 8/8.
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
