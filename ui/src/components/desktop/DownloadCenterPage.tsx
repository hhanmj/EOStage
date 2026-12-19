import React, { useState } from "react";
import { DesktopDownloadDrawer, type DesktopPendingDownloadPreparation, type TaskOutputRef } from "./DesktopDownloadDrawer";
import { LocalAssetsModal } from "./LocalAssetsModal";
import { useI18n } from "@/i18n";
import { Button } from "@/components/ui/button";
import type { AccountId, ApplicationTask } from "@/shell/api/types";
import type { DownloadLayout } from "@/lib/generated/v3-contracts";
import type {
  RequiredRuntimeComponentId,
  RuntimeComponentPromptReason,
} from "@/lib/runtimeComponentRequirement";

export interface DownloadCenterPageProps {
  tasks?: ApplicationTask[];
  aoiGeojson?: Record<string, unknown> | null;
  onOpenFolder?: (task: TaskOutputRef) => void | Promise<void>;
  onTaskAction?: (
    taskId: string,
    revision: number,
    action: "pause" | "resume" | "retry" | "cancel"
  ) => Promise<void>;
  onHistoricalMutationApplied?: () => void | Promise<void>;
  newTaskPolicy?: { concurrency: number; layout: DownloadLayout } | null;
  pendingPreparations?: readonly DesktopPendingDownloadPreparation[];
  onDismissPreparation?: (id: string) => void;
  onConfigureAccount?: (accountId?: AccountId) => void;
  onInstallRuntimeComponents?: (
    missing: RequiredRuntimeComponentId[],
    reason: RuntimeComponentPromptReason
  ) => void;
}

export function DownloadCenterPage({
  tasks,
  aoiGeojson,
  onOpenFolder,
  onTaskAction,
  onHistoricalMutationApplied,
  newTaskPolicy,
  pendingPreparations,
  onDismissPreparation,
  onConfigureAccount,
  onInstallRuntimeComponents,
}: DownloadCenterPageProps) {
  const [localAssetsOpen, setLocalAssetsOpen] = useState(false);
  const { t } = useI18n();
  return (
    <div className="flex h-full w-full min-w-0 flex-1 flex-col overflow-hidden bg-sp-surface">
      <div className="flex shrink-0 items-center justify-end border-b border-sp-line px-3 py-2">
        <Button
          type="button"
          variant="outline"
          size="sm"
          onClick={() => setLocalAssetsOpen(true)}
        >
          {t("downloads.localAssets.open")}
        </Button>
      </div>
      <div className="min-h-0 flex-1">
        <DesktopDownloadDrawer
          open={true}
          variant="page"
          tasks={tasks}
          onOpenFolder={onOpenFolder}
          onTaskAction={onTaskAction}
          onHistoricalMutationApplied={onHistoricalMutationApplied}
          newTaskPolicy={newTaskPolicy}
          pendingPreparations={pendingPreparations}
          onDismissPreparation={onDismissPreparation}
          onConfigureAccount={onConfigureAccount}
          onInstallRuntimeComponents={onInstallRuntimeComponents}
        />
      </div>
      <LocalAssetsModal
        open={localAssetsOpen}
        onClose={() => setLocalAssetsOpen(false)}
        aoiGeojson={aoiGeojson}
        tasks={tasks}
      />
    </div>
  );
}
