import React from "react";
import { UnifiedTurnProcessHeader } from "./AgentThinkingCard";

export interface TurnWorkProcessTreeProps {
  turnKey: string;
  isActive: boolean;
  isPaused?: boolean;
  isCancelling?: boolean;
  pausedAccumMs?: number;
  pauseStartedAtMs?: number | null;
  frozenAtMs?: number | null;
  isExpanded: boolean;
  onToggle: () => void;
  startedAtMs: number | null;
  durationMs: number;
  toolStepCount: number;
  runningToolHint: string | null;
  liveSummaryPreview: string | null;
  children: React.ReactNode;
}

export function TurnWorkProcessTree({
  turnKey,
  isActive,
  isPaused,
  isCancelling,
  pausedAccumMs,
  pauseStartedAtMs,
  frozenAtMs,
  isExpanded,
  onToggle,
  startedAtMs,
  durationMs,
  toolStepCount,
  runningToolHint,
  liveSummaryPreview,
  children,
}: TurnWorkProcessTreeProps) {
  return (
    <div
      data-testid="agent-turn-process-block"
      className="flex flex-col gap-1 w-full"
    >
      <UnifiedTurnProcessHeader
        key={`turn-fold-${turnKey}`}
        turnKey={turnKey}
        isActive={isActive}
        isPaused={isPaused}
        isCancelling={isCancelling}
        pausedAccumMs={pausedAccumMs}
        pauseStartedAtMs={pauseStartedAtMs}
        frozenAtMs={frozenAtMs}
        isExpanded={isExpanded}
        onToggle={onToggle}
        startedAtMs={startedAtMs}
        durationMs={durationMs}
        toolStepCount={toolStepCount}
        runningToolHint={runningToolHint}
        liveSummaryPreview={liveSummaryPreview}
      />
      {isExpanded && (
        <div
          data-testid="agent-turn-process-tree-body"
          className="ml-[7px] border-l border-sp-line pl-3 flex flex-col gap-1.5 pt-1 w-full"
        >
          {children}
        </div>
      )}
    </div>
  );
}
