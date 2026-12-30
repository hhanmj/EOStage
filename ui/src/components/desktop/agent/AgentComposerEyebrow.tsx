/**
 * AgentComposerEyebrow.tsx
 * 输入框上方同心圆眉栏（替换旧版重复消息时间线的「运行记录」条）：
 * 1. 当存在排队待发消息 (`queuedMessages.length > 0`) 或正在转向 (`isSteering`) 时，自动切换为「待发消息队列条」：
 *    支持一键「立即引导」插队转向、取回输入框编辑（纯图标）、移除（纯图标）；
 * 2. 平时默认收拢展示「当前研究区 · 已检出影像数 · 已勾选景数 · 本会话下载任务进度」速览，点击直达右侧分屏地图或任务面板。
 */

import React, { useState } from "react";
import {
  CheckSquare,
  Download,
  Layers,
  Loader2,
  MapPin,
  Paperclip,
  Pencil,
  SendHorizontal,
  Trash2,
  X,
  Zap,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import type { SteerChannel, SteerItem } from "@/shell/api/workspaceComputeTypes";

export interface QueuedComposerMessage {
  id: string;
  text: string;
  attachmentCount?: number;
}

export interface AgentComposerEyebrowProps {
  hasBoundAoi: boolean;
  aoiLabel?: string | null;
  onOpenMap: () => void;
  onSelectAdminRegion?: () => void;
  onClearAoi?: () => void;
  sourceLabel?: string | null;
  scenesCount: number;
  checkedCount: number;
  onOpenResults: () => void;
  activeTaskCount: number;
  completedTaskCount: number;
  onOpenTasks: () => void;
  queuedMessages: readonly QueuedComposerMessage[];
  isSteering?: boolean;
  onSteerQueued: (id: string) => void;
  onEditQueued: (id: string) => void;
  onRemoveQueued: (id: string) => void;
  isRunning?: boolean;
  /** True when the active run is paused awaiting a user answer or approval card; hides the live steer queue bar to avoid contradicting the paused prompt. */
  awaitingUserResponse?: boolean;
  steerQueue?: readonly SteerItem[];
  onEnqueueSteer?: (channel: SteerChannel, text: string) => Promise<void> | void;
  onWithdrawSteer?: (steerId: string) => Promise<void> | void;
  onClearSteerQueue?: () => Promise<void> | void;
  workbenchHandoff?: {
    label: string;
    onDismiss: () => void;
    onOpenMap?: () => void;
  } | null;
}

export function AgentComposerEyebrow({
  hasBoundAoi,
  aoiLabel,
  onOpenMap,
  onSelectAdminRegion,
  onClearAoi,
  sourceLabel,
  scenesCount,
  checkedCount,
  onOpenResults,
  activeTaskCount,
  completedTaskCount,
  onOpenTasks,
  queuedMessages,
  isSteering = false,
  onSteerQueued,
  onEditQueued,
  onRemoveQueued,
  isRunning = false,
  awaitingUserResponse = false,
  steerQueue = [],
  onEnqueueSteer,
  onWithdrawSteer,
  onClearSteerQueue,
  workbenchHandoff = null,
}: AgentComposerEyebrowProps) {
  const { t } = useI18n();
  const [steerDraft, setSteerDraft] = useState("");
  const [steerChannel, setSteerChannel] = useState<SteerChannel>("steer");
  const [submittingSteer, setSubmittingSteer] = useState(false);

  const handleSteerSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = steerDraft.trim();
    if (!trimmed || !onEnqueueSteer || submittingSteer) return;
    setSubmittingSteer(true);
    try {
      await onEnqueueSteer(steerChannel, trimmed);
      setSteerDraft("");
    } finally {
      setSubmittingSteer(false);
    }
  };

  const steerChannelLabel = (ch: SteerChannel) =>
    ch === "follow_up"
      ? t("agent.steerQueue.channelFollowUp")
      : ch === "aside"
        ? t("agent.steerQueue.channelAside")
        : t("agent.steerQueue.channelSteer");

  const showSteerBar = Boolean(
    onEnqueueSteer && !awaitingUserResponse && (isRunning || steerQueue.length > 0),
  );

  if (isSteering || queuedMessages.length > 0 || showSteerBar) {
    return (
      <div
        data-testid="agent-queued-messages-eyebrow"
        className="flex flex-col gap-1 py-0.5 select-none"
      >
        {isSteering && (
          <div className="flex items-center gap-1.5 text-xs text-sp-accent font-medium">
            <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" />
            <span className="truncate">{t("agent.queue.steeringActive")}</span>
          </div>
        )}

        {queuedMessages.length > 0 && (
          <div className="flex flex-col gap-1">
            <div className="flex items-center justify-between gap-2 text-xs text-sp-text-muted">
              <span className="font-medium text-sp-text-secondary">
                {t("agent.queue.queuedCount", { count: queuedMessages.length })}
              </span>
            </div>

            {queuedMessages.map((msg) => (
              <div
                key={msg.id}
                data-testid="agent-queued-message-row"
                className="flex items-center justify-between gap-2 rounded-lg border border-sp-line bg-sp-card px-2.5 py-1 text-xs"
              >
                <span className="min-w-0 flex-1 truncate text-sp-text select-text">
                  {msg.text.trim().length > 0
                    ? msg.text
                    : msg.attachmentCount && msg.attachmentCount > 0
                      ? `[${msg.attachmentCount}]`
                      : msg.text}
                </span>

                <div className="flex items-center gap-1 shrink-0">
                  <button
                    type="button"
                    data-testid="btn-steer-queued-msg"
                    disabled={isSteering}
                    onClick={() => onSteerQueued(msg.id)}
                    title={t("agent.queue.steerNow")}
                    className="inline-flex items-center gap-1 rounded-md bg-sp-hover px-2 py-0.5 text-xs font-medium text-sp-accent hover:bg-sp-selected disabled:opacity-50 cursor-pointer transition-colors"
                  >
                    <Zap className="h-3 w-3 shrink-0" />
                    <span>{t("agent.queue.steerNow")}</span>
                  </button>

                  <button
                    type="button"
                    data-testid="btn-edit-queued-msg"
                    onClick={() => onEditQueued(msg.id)}
                    title={t("agent.queue.editQueued")}
                    aria-label={t("agent.queue.editQueued")}
                    className="inline-flex h-6 w-6 items-center justify-center rounded-md text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
                  >
                    <Pencil className="h-3 w-3" />
                  </button>

                  <button
                    type="button"
                    data-testid="btn-remove-queued-msg"
                    onClick={() => onRemoveQueued(msg.id)}
                    title={t("agent.queue.removeQueued")}
                    aria-label={t("agent.queue.removeQueued")}
                    className="inline-flex h-6 w-6 items-center justify-center rounded-md text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
                  >
                    <X className="h-3 w-3" />
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
        {showSteerBar && (
          <div
            data-testid="agent-steer-queue-bar"
            className="flex flex-col gap-1.5 rounded-sp-md border border-sp-line bg-sp-card/80 px-2.5 py-2"
          >
            <div className="flex items-center justify-between gap-2 text-xs">
              <span className="inline-flex items-center gap-1.5 font-medium text-sp-text-secondary">
                <Zap className="h-3.5 w-3.5 text-sp-accent" />
                <span>{t("agent.steerQueue.barLabel")}</span>
                {steerQueue.length > 0 && (
                  <span
                    data-testid="agent-steer-queued-count"
                    className="rounded-full bg-sp-hover px-2 py-0.5 text-xs font-medium text-sp-accent"
                  >
                    {t("agent.steerQueue.queuedCount", { count: steerQueue.length })}
                  </span>
                )}
              </span>
              {steerQueue.length > 0 && onClearSteerQueue && (
                <button
                  type="button"
                  data-testid="btn-clear-steer-queue"
                  onClick={() => void onClearSteerQueue()}
                  className="inline-flex items-center gap-1 rounded-sp-sm px-1.5 py-0.5 text-xs text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-danger-text cursor-pointer"
                >
                  <Trash2 className="h-3 w-3" />
                  <span>{t("agent.steerQueue.clearAllBtn")}</span>
                </button>
              )}
            </div>

            {steerQueue.length > 0 && (
              <div className="flex flex-col gap-1">
                {steerQueue.map((item) => (
                  <div
                    key={item.steer_id}
                    data-testid="agent-steer-queue-item"
                    className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 text-xs"
                  >
                    <span className="shrink-0 rounded-full bg-sp-hover px-2 py-0.5 text-xs font-medium text-sp-accent">
                      {steerChannelLabel(item.channel)}
                    </span>
                    <span className="min-w-0 flex-1 truncate text-sp-text select-text">
                      {item.text}
                    </span>
                    {onWithdrawSteer && (
                      <button
                        type="button"
                        data-testid={`btn-withdraw-steer-${item.steer_id}`}
                        onClick={() => void onWithdrawSteer(item.steer_id)}
                        aria-label={t("agent.steerQueue.withdrawBtn")}
                        title={t("agent.steerQueue.withdrawBtn")}
                        className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-sp-sm text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                      >
                        <X className="h-3 w-3" />
                      </button>
                    )}
                  </div>
                ))}
              </div>
            )}

            {isRunning && onEnqueueSteer && (
              <form onSubmit={handleSteerSubmit} className="flex flex-wrap items-center gap-1.5">
                <div
                  className="inline-flex shrink-0 items-center rounded-sp-sm border border-sp-line bg-sp-surface p-0.5"
                  role="group"
                  aria-label={t("agent.steerQueue.barLabel")}
                >
                  {(["steer", "aside", "follow_up"] as const).map((ch) => (
                    <button
                      key={ch}
                      type="button"
                      data-testid={`btn-steer-channel-${ch}`}
                      aria-pressed={steerChannel === ch}
                      onClick={() => setSteerChannel(ch)}
                      className={cn(
                        "rounded-sp-xs px-1.5 py-0.5 text-xs font-medium transition-colors cursor-pointer",
                        steerChannel === ch
                          ? "bg-sp-hover text-sp-accent"
                          : "text-sp-text-secondary hover:text-sp-text"
                      )}
                    >
                      {steerChannelLabel(ch)}
                    </button>
                  ))}
                </div>
                <button
                  type="button"
                  data-testid="btn-toggle-steer-channel"
                  onClick={() =>
                    setSteerChannel((prev) =>
                      prev === "steer" ? "aside" : prev === "aside" ? "follow_up" : "steer"
                    )
                  }
                  className="sr-only"
                  tabIndex={-1}
                >
                  {steerChannelLabel(steerChannel)}
                </button>
                <input
                  type="text"
                  data-testid="input-steer-queue"
                  aria-label={t("agent.steerQueue.inputPlaceholder")}
                  value={steerDraft}
                  onChange={(e) => setSteerDraft(e.target.value)}
                  placeholder={t("agent.steerQueue.inputPlaceholder")}
                  className="min-w-0 flex-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none"
                />
                <button
                  type="submit"
                  data-testid="btn-submit-steer-queue"
                  disabled={!steerDraft.trim() || submittingSteer}
                  className="inline-flex shrink-0 items-center gap-1 rounded-sp-sm bg-sp-accent-fill px-2.5 py-1 text-xs font-medium text-sp-accent-ink transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
                >
                  <SendHorizontal className="h-3 w-3" />
                  <span>{t("agent.steerQueue.sendSteer")}</span>
                </button>
              </form>
            )}
          </div>
        )}
        {workbenchHandoff && (
          <div className="flex items-center gap-1.5 pt-0.5 text-xs">
            <div
              data-testid="agent-workbench-handoff-chip"
              className="inline-flex items-center gap-1 min-w-0 rounded-full bg-sp-hover/70 px-2 py-0.5 text-sp-text"
            >
              <button
                type="button"
                onClick={workbenchHandoff.onOpenMap ?? onOpenMap}
                title={t("agent.liveContext.viewWorkbenchHandoffOnMap")}
                className="inline-flex items-center gap-1 min-w-0 text-left hover:text-sp-accent cursor-pointer transition-colors"
              >
                <Paperclip className="h-3 w-3 text-sp-accent shrink-0" />
                <span className="max-w-[260px] truncate font-medium tabular-nums">
                  {workbenchHandoff.label}
                </span>
              </button>
              <button
                type="button"
                data-testid="btn-dismiss-workbench-handoff"
                onClick={workbenchHandoff.onDismiss}
                aria-label={t("agent.liveContext.dismissWorkbenchHandoff")}
                title={t("agent.liveContext.dismissWorkbenchHandoff")}
                className="rounded-full p-0.5 text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
              >
                <X className="h-3 w-3" />
              </button>
            </div>
          </div>
        )}
      </div>
    );
  }

  const totalTasks = activeTaskCount + completedTaskCount;

  return (
    <div
      data-testid="agent-live-context-bar"
      className="flex flex-wrap items-center gap-x-2.5 gap-y-1 text-xs select-none"
    >
      {hasBoundAoi ? (
        <div
          data-testid="agent-context-aoi-pill"
          className="inline-flex items-center gap-1 min-w-0 text-sp-text"
        >
          <button
            type="button"
            onClick={onOpenMap}
            className="inline-flex items-center gap-1 min-w-0 text-left hover:text-sp-accent cursor-pointer transition-colors"
            title={t("agent.liveContext.viewAoiOnMap")}
          >
            <MapPin className="h-3.5 w-3.5 text-sp-accent shrink-0" />
            <span className="max-w-[200px] truncate font-medium">
              {t("agent.liveContext.aoi", {
                name: aoiLabel || t("agent.liveContext.selectedBounds"),
              })}
            </span>
          </button>
          {onClearAoi && (
            <button
              type="button"
              data-testid="btn-clear-context-aoi"
              onClick={onClearAoi}
              aria-label={t("agent.liveContext.clearAoi")}
              title={t("agent.liveContext.clearAoi")}
              className="rounded-full p-0.5 text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
            >
              <X className="h-3 w-3" />
            </button>
          )}
        </div>
      ) : (
        <button
          type="button"
          data-testid="agent-context-aoi-pill"
          onClick={() => (onSelectAdminRegion ? onSelectAdminRegion() : onOpenMap())}
          className="inline-flex items-center gap-1 text-sp-text-secondary hover:text-sp-text cursor-pointer transition-colors"
        >
          <MapPin className="h-3.5 w-3.5 text-sp-text-muted shrink-0" />
          <span>{t("agent.liveContext.globalViewSelectAoi")}</span>
        </button>
      )}

      {workbenchHandoff ? (
        <>
          <span className="text-sp-line">·</span>
          <div
            data-testid="agent-workbench-handoff-chip"
            className="inline-flex items-center gap-1 min-w-0 rounded-full bg-sp-hover/70 px-2 py-0.5 text-sp-text"
          >
            <button
              type="button"
              onClick={workbenchHandoff.onOpenMap ?? onOpenMap}
              title={t("agent.liveContext.viewWorkbenchHandoffOnMap")}
              className="inline-flex items-center gap-1 min-w-0 text-left hover:text-sp-accent cursor-pointer transition-colors"
            >
              <Paperclip className="h-3 w-3 text-sp-accent shrink-0" />
              <span className="max-w-[260px] truncate font-medium tabular-nums">
                {workbenchHandoff.label}
              </span>
            </button>
            <button
              type="button"
              data-testid="btn-dismiss-workbench-handoff"
              onClick={workbenchHandoff.onDismiss}
              aria-label={t("agent.liveContext.dismissWorkbenchHandoff")}
              title={t("agent.liveContext.dismissWorkbenchHandoff")}
              className="rounded-full p-0.5 text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
            >
              <X className="h-3 w-3" />
            </button>
          </div>
        </>
      ) : scenesCount > 0 ? (
        <>
          <span className="text-sp-line">·</span>
          <button
            type="button"
            data-testid="agent-context-batch-pill"
            onClick={onOpenMap}
            className="inline-flex items-center gap-1 text-sp-text hover:text-sp-accent cursor-pointer transition-colors"
          >
            <Layers className="h-3.5 w-3.5 text-sp-accent shrink-0" />
            <span className="max-w-[210px] truncate font-medium tabular-nums">
              {t("agent.liveContext.batchInline", {
                name: sourceLabel || t("agent.liveContext.currentResults"),
                count: scenesCount,
              })}
            </span>
          </button>
        </>
      ) : null}

      {checkedCount > 0 && (
        <>
          <span className="text-sp-line">·</span>
          <button
            type="button"
            data-testid="agent-context-checked-pill"
            onClick={onOpenResults}
            className="inline-flex items-center gap-1 font-medium text-sp-accent hover:underline cursor-pointer transition-colors"
          >
            <CheckSquare className="h-3.5 w-3.5 shrink-0" />
            <span>{t("agent.liveContext.checked", { count: checkedCount })}</span>
          </button>
        </>
      )}

      {totalTasks > 0 && (
        <>
          <span className="text-sp-line">·</span>
          <button
            type="button"
            data-testid="agent-context-tasks-pill"
            onClick={onOpenTasks}
            className={cn(
              "inline-flex items-center gap-1 cursor-pointer transition-colors hover:text-sp-accent",
              activeTaskCount > 0 ? "font-medium text-sp-accent" : "text-sp-text-secondary"
            )}
          >
            <Download className="h-3.5 w-3.5 shrink-0" />
            <span className="tabular-nums">
              {activeTaskCount > 0
                ? completedTaskCount > 0
                  ? t("agent.liveContext.tasksDownloadingWithDone", {
                      active: activeTaskCount,
                      done: completedTaskCount,
                    })
                  : t("agent.liveContext.tasksDownloading", { active: activeTaskCount })
                : t("agent.liveContext.tasksCompleted", { done: completedTaskCount })}
            </span>
          </button>
        </>
      )}
    </div>
  );
}
