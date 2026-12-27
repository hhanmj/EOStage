/**
 * AgentContextHud.tsx
 * 对话框底部工具栏 (`agent-composer-toolbar`) 内的会话上下文容量监控组件（纯极简圆环模式）：
 * - 工具栏内仅渲染纯粹的圆圈 SVG 进度环触发器（无多余行内文字）；
 * - 悬停或点击展开双层同心圆上下文容量分解托盘（含真实模型徽章、已用百分比与 XXK / 1.05M、
 *   对话消息/系统工具/技能/系统提示词四色分段条与图例、平均缓存命中率、自动压缩详情与固定约束）。
 */

import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { AlertTriangle, Archive, Loader2, Pin, Plus, X } from "lucide-react";
import type { CompactionStatusEvent, PinnedConstraint } from "@/shell/api/workspaceComputeTypes";
import {
  agentSessionPinnedConstraintsList,
  agentSessionPinnedConstraintsRemove,
  agentSessionPinnedConstraintsUpsert,
} from "@/lib/workspaceComputeBridge";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import {
  computeContextTelemetry,
  formatCompactTokens,
  type ContextTelemetryEventLike,
  type ContextTelemetryRunSummary,
} from "@/lib/performanceAndUsagePrefs";

export type PulseTabId = "context";

export interface AgentContextHudProps {
  sessionId?: string | null;
  runs?: readonly ContextTelemetryRunSummary[];
  events?: readonly ContextTelemetryEventLike[];
  draftText?: string;
  maxContextTokens?: number;
  modelLabel?: string;
  compact?: boolean;
  compactionPulse?: boolean;
  compactionStatus?: CompactionStatusEvent | null;
  onOpenSettings?: () => void;
}

const RING_RADIUS = 6;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

function cubicBezier032_072_0_1(t: number): number {
  const x = Math.max(0, Math.min(1, t));
  return 1 - Math.pow(1 - x, 3.2);
}

function canAnimateInLiveBrowser(el: HTMLElement | null): boolean {
  if (!el || typeof window === "undefined" || typeof window.requestAnimationFrame !== "function") {
    return false;
  }
  try {
    if (
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches
    ) {
      return false;
    }
  } catch {
    // ignore
  }
  return el.offsetWidth > 0 || el.offsetHeight > 0;
}

/**
 * 上下文仪表里程表数值插值：
 * - 首帧挂载或 jsdom / reduced-motion 下立即同步返回目标值，保障同步测试零延迟；
 * - 真实浏览器中当数值发生增量变化时，以 500ms cubic-bezier(0.32, 0.72, 0, 1) 平滑滚动。
 */
function useOdometerNumber(
  target: number,
  hostRef: React.RefObject<HTMLElement | null>,
  durationMs = 500
): number {
  const [displayVal, setDisplayVal] = useState<number>(target);
  const prevTargetRef = useRef<number>(target);
  const rafRef = useRef<number | null>(null);

  useEffect(() => {
    const fromVal = prevTargetRef.current;
    prevTargetRef.current = target;
    if (fromVal === target || !canAnimateInLiveBrowser(hostRef.current)) {
      setDisplayVal(target);
      return;
    }
    if (rafRef.current !== null) {
      window.cancelAnimationFrame(rafRef.current);
    }
    const start = performance.now();
    const tick = (now: number) => {
      const elapsed = now - start;
      const p = Math.min(1, elapsed / durationMs);
      const eased = cubicBezier032_072_0_1(p);
      setDisplayVal(fromVal + (target - fromVal) * eased);
      if (p < 1) {
        rafRef.current = window.requestAnimationFrame(tick);
      } else {
        rafRef.current = null;
        setDisplayVal(target);
      }
    };
    rafRef.current = window.requestAnimationFrame(tick);
    return () => {
      if (rafRef.current !== null) {
        window.cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
    };
  }, [durationMs, hostRef, target]);

  return canAnimateInLiveBrowser(hostRef.current) ? displayVal : target;
}

export function AgentContextHud({
  sessionId = null,
  runs = [],
  events = [],
  draftText = "",
  maxContextTokens = 1_000_000,
  modelLabel,
  compact = false,
  compactionPulse = false,
  compactionStatus = null,
}: AgentContextHudProps) {
  const { t } = useI18n();
  const [hoveredOpen, setHoveredOpen] = useState(false);
  const [pinnedOpen, setPinnedOpen] = useState(false);
  const [autoCompactFlash, setAutoCompactFlash] = useState(false);
  const [pinnedConstraints, setPinnedConstraints] = useState<PinnedConstraint[]>([]);
  const [newConstraintText, setNewConstraintText] = useState("");
  const [constraintsBusy, setConstraintsBusy] = useState(false);
  const [constraintsError, setConstraintsError] = useState<string | null>(null);
  const constraintsReqSeqRef = useRef(0);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const prevContextTokensRef = useRef<number>(0);

  // Load pinned session constraints keyed by sessionId with monotonic generation guard.
  useEffect(() => {
    const reqId = ++constraintsReqSeqRef.current;
    setPinnedConstraints([]);
    setConstraintsError(null);
    setConstraintsBusy(false);
    if (!sessionId) return;
    void agentSessionPinnedConstraintsList(sessionId)
      .then((list) => {
        if (reqId !== constraintsReqSeqRef.current) return;
        setPinnedConstraints(list);
      })
      .catch((err) => {
        if (reqId !== constraintsReqSeqRef.current) return;
        setConstraintsError(
          t("agent.compaction.pinnedConstraintError", {
            error: err instanceof Error ? err.message : String(err),
          })
        );
      });
  }, [sessionId, t]);

  const handleAddConstraint = async (e: React.FormEvent) => {
    e.preventDefault();
    const text = newConstraintText.trim();
    if (!sessionId || !text || constraintsBusy) return;
    const reqId = ++constraintsReqSeqRef.current;
    setConstraintsBusy(true);
    setConstraintsError(null);
    try {
      const updated = await agentSessionPinnedConstraintsUpsert(sessionId, {
        id: `pin-${Date.now().toString(36)}`,
        text,
        scope: "session",
      });
      if (reqId !== constraintsReqSeqRef.current) return;
      setPinnedConstraints(updated);
      setNewConstraintText("");
    } catch (err) {
      if (reqId !== constraintsReqSeqRef.current) return;
      setConstraintsError(
        t("agent.compaction.pinnedConstraintError", {
          error: err instanceof Error ? err.message : String(err),
        })
      );
    } finally {
      if (reqId === constraintsReqSeqRef.current) setConstraintsBusy(false);
    }
  };

  const handleRemoveConstraint = async (constraintId: string) => {
    if (!sessionId || constraintsBusy) return;
    const reqId = ++constraintsReqSeqRef.current;
    setConstraintsBusy(true);
    setConstraintsError(null);
    try {
      const updated = await agentSessionPinnedConstraintsRemove(sessionId, constraintId);
      if (reqId !== constraintsReqSeqRef.current) return;
      setPinnedConstraints(updated);
    } catch (err) {
      if (reqId !== constraintsReqSeqRef.current) return;
      setConstraintsError(
        t("agent.compaction.pinnedConstraintError", {
          error: err instanceof Error ? err.message : String(err),
        })
      );
    } finally {
      if (reqId === constraintsReqSeqRef.current) setConstraintsBusy(false);
    }
  };
  const [popoverOffset, setPopoverOffset] = useState<{ shiftX: number; maxWidth: number | null }>({
    shiftX: 0,
    maxWidth: null,
  });

  useEffect(() => {
    if (!pinnedOpen && !hoveredOpen) return;
    const handleOutside = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setPinnedOpen(false);
        setHoveredOpen(false);
      }
    };
    const handleKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setPinnedOpen(false);
        setHoveredOpen(false);
      }
    };
    document.addEventListener("mousedown", handleOutside);
    document.addEventListener("keydown", handleKey);
    return () => {
      document.removeEventListener("mousedown", handleOutside);
      document.removeEventListener("keydown", handleKey);
    };
  }, [pinnedOpen, hoveredOpen]);

  const snap = useMemo(
    () => computeContextTelemetry({ runs, events, draftText, maxContextTokens }),
    [runs, events, draftText, maxContextTokens]
  );

  // 自动压缩瞬态翡翠绿呼吸（当上下文 Token 发生 >=20% 压缩回落时触发 1.2s 脉冲）
  useEffect(() => {
    const prev = prevContextTokensRef.current;
    const curr = snap.currentContextTokens;
    prevContextTokensRef.current = curr;
    if (prev >= 2000 && curr > 0 && curr <= prev * 0.8) {
      setAutoCompactFlash(true);
      const timer = window.setTimeout(() => setAutoCompactFlash(false), 1200);
      return () => window.clearTimeout(timer);
    }
  }, [snap.currentContextTokens]);

  const isCompacting = Boolean(compactionPulse || autoCompactFlash);
  const animatedContextTokens = useOdometerNumber(snap.currentContextTokens, rootRef);
  const animatedContextPct = useOdometerNumber(snap.contextPct, rootRef);

  void compact;

  const isPopoverOpen = pinnedOpen || hoveredOpen;

  useLayoutEffect(() => {
    if (!isPopoverOpen) {
      setPopoverOffset((prev) =>
        prev.shiftX === 0 && prev.maxWidth === null ? prev : { shiftX: 0, maxWidth: null }
      );
      return;
    }
    const clampPopover = () => {
      const rootEl = rootRef.current;
      const popEl = popoverRef.current;
      if (!rootEl || !popEl || typeof window === "undefined") return;
      const boundsEl =
        (rootEl.closest(".cds-composer-shell") as HTMLElement | null) ??
        (rootEl.closest(".agent-split") as HTMLElement | null);
      const boundsRect = boundsEl?.getBoundingClientRect();
      const popRect = popEl.getBoundingClientRect();
      if (popRect.width <= 0) return;
      const minLeft = boundsRect ? Math.max(8, boundsRect.left + 8) : 8;
      const maxRight = boundsRect
        ? Math.min(window.innerWidth - 8, boundsRect.right - 8)
        : window.innerWidth - 8;
      const availWidth = Math.max(220, Math.floor(maxRight - minLeft));
      const nextMaxWidth = availWidth < 340 ? availWidth : null;
      const naturalLeft = popRect.left - popoverOffset.shiftX;
      const naturalRight = popRect.right - popoverOffset.shiftX;
      let shiftX = 0;
      if (naturalLeft < minLeft) {
        shiftX = minLeft - naturalLeft;
      }
      if (naturalRight + shiftX > maxRight) {
        shiftX -= naturalRight + shiftX - maxRight;
      }
      if (naturalLeft + shiftX < minLeft) {
        shiftX = minLeft - naturalLeft;
      }
      const roundedShift = Math.round(shiftX);
      setPopoverOffset((prev) =>
        prev.shiftX === roundedShift && prev.maxWidth === nextMaxWidth
          ? prev
          : { shiftX: roundedShift, maxWidth: nextMaxWidth }
      );
    };
    clampPopover();
    window.addEventListener("resize", clampPopover);
    return () => window.removeEventListener("resize", clampPopover);
  }, [isPopoverOpen, popoverOffset.shiftX]);

  const handleToggleContextPopover = () => {
    setPinnedOpen((prev) => !prev);
  };

  const cacheRateDisplay = snap.hasCacheData
    ? `${snap.cacheHitPct.toFixed(1)}%`
    : t("agent.pulse.unreported");
  const ringPct =
    snap.currentContextTokens <= 0 ? 0 : Math.min(100, Math.max(4, snap.contextPct));
  const ringOffset = RING_CIRCUMFERENCE - (ringPct / 100) * RING_CIRCUMFERENCE;
  const contextTone = snap.isNearAutoCompact
    ? "warn"
    : snap.contextPct >= 50
      ? "info"
      : "safe";
  const ringColor =
    contextTone === "warn"
      ? "text-sp-warning-text"
      : contextTone === "info"
        ? "text-sp-accent"
        : "text-sp-success-text";

  const pillClass = cn(
    "sp-morph-island-shell inline-flex h-7 w-7 items-center justify-center rounded-full border px-0 text-xs tabular-nums whitespace-nowrap cursor-pointer shrink-0",
    isPopoverOpen
      ? "border-sp-line bg-sp-card text-sp-text sp-solid-glass-card"
      : "border-transparent text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"
  );

  const pillTitle = t("agent.pulse.pillTitle");
  const resolvedModelBadge =
    modelLabel && modelLabel.trim().length > 0 ? modelLabel.trim() : t("agent.pulse.currentModelFallback");

  const formatPulsePercent = (tokens: number, maxTokens: number, displayPct: number): string => {
    if (!Number.isFinite(tokens) || tokens <= 0 || !Number.isFinite(maxTokens) || maxTokens <= 0) {
      return "0.0%";
    }
    const rawPct = (tokens / maxTokens) * 100;
    if (!Number.isFinite(rawPct) || rawPct < 0.1) {
      return "0.0%";
    }
    return `${Math.min(100, displayPct).toFixed(1)}%`;
  };

  const usedPctDisplay = formatPulsePercent(
    snap.currentContextTokens,
    snap.maxContextTokens,
    animatedContextPct
  );

  const usedTokensDisplay =
    snap.currentContextTokens > 0
      ? formatCompactTokens(Math.round(animatedContextTokens))
      : "0";

  // 四色分类进度条各段占最大上下文窗口的宽度百分比（五色科研语义令牌）
  const catList = [
    {
      key: "messages" as const,
      label: t("agent.pulse.catMessages"),
      dotClass: "bg-sp-sem-cobalt-dot",
      barClass: "bg-sp-sem-cobalt-dot",
      tokens: snap.categories.messages.tokens,
      pct: snap.categories.messages.pct,
    },
    {
      key: "tools" as const,
      label: t("agent.pulse.catTools"),
      dotClass: "bg-sp-sem-amber-dot",
      barClass: "bg-sp-sem-amber-dot",
      tokens: snap.categories.tools.tokens,
      pct: snap.categories.tools.pct,
    },
    {
      key: "skills" as const,
      label: t("agent.pulse.catSkills"),
      dotClass: "bg-sp-sem-violet-dot",
      barClass: "bg-sp-sem-violet-dot",
      tokens: snap.categories.skills.tokens,
      pct: snap.categories.skills.pct,
    },
    {
      key: "system" as const,
      label: t("agent.pulse.catSystem"),
      dotClass: "bg-sp-sem-teal-dot",
      barClass: "bg-sp-sem-teal-dot",
      tokens: snap.categories.system.tokens,
      pct: snap.categories.system.pct,
    },
  ];

  return (
    <div
      ref={rootRef}
      data-testid="agent-context-hud"
      data-hud-mode="minimal"
      onMouseLeave={() => setHoveredOpen(false)}
      className="relative inline-flex flex-nowrap items-center gap-1 select-none shrink-0"
    >
      {compactionStatus && (
        <button
          type="button"
          data-testid="agent-compaction-indicator"
          onClick={handleToggleContextPopover}
          title={t("agent.compaction.tokenDelta", {
            before: formatCompactTokens(compactionStatus.before_tokens),
            after: formatCompactTokens(compactionStatus.after_tokens),
          })}
          className={cn(
            "inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-xs font-medium transition-colors cursor-pointer",
            compactionStatus.phase === "failed"
              ? "border-sp-danger-text/30 bg-sp-danger-bg text-sp-danger-text"
              : compactionStatus.phase === "started"
                ? "border-sp-line bg-sp-hover text-sp-accent"
                : "border-sp-line bg-sp-success-bg text-sp-success-text"
          )}
        >
          {compactionStatus.phase === "started" ? (
            <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
          ) : compactionStatus.phase === "failed" ? (
            <AlertTriangle className="h-3 w-3 shrink-0" />
          ) : (
            <Archive className="h-3 w-3 shrink-0" />
          )}
          <span className="truncate">
            {compactionStatus.phase === "started"
              ? t("agent.compaction.startedBadge")
              : compactionStatus.phase === "failed"
                ? t("agent.compaction.failedBadge")
                : t("agent.compaction.completedBadge")}
          </span>
        </button>
      )}

      {/* 上下文状态触发器：仅渲染纯粹圆圈 SVG 进度环，悬停或点击展示容量明细浮层 */}
      <button
        type="button"
        data-testid="pulse-pill-context"
        aria-label={t("agent.pulse.contextPillAria", { pct: usedPctDisplay })}
        aria-pressed={isPopoverOpen}
        onMouseEnter={() => setHoveredOpen(true)}
        onClick={handleToggleContextPopover}
        title={pillTitle}
        className={pillClass}
      >
        <svg
          data-testid="pulse-context-ring-svg"
          className="h-4 w-4 shrink-0 -rotate-90"
          viewBox="0 0 16 16"
          aria-hidden="true"
        >
          <circle
            cx="8"
            cy="8"
            r={RING_RADIUS}
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            className="text-sp-line"
          />
          <circle
            cx="8"
            cy="8"
            r={RING_RADIUS}
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeDasharray={RING_CIRCUMFERENCE}
            strokeDashoffset={ringOffset}
            strokeLinecap="round"
            style={{
              transition:
                "stroke-dashoffset 420ms cubic-bezier(0.22, 1, 0.36, 1), color 240ms ease",
            }}
            className={isCompacting ? "text-sp-sem-emerald-dot" : ringColor}
          />
        </svg>
      </button>

      {/* 悬停 / 点击浮层面板：双层同心圆托盘 + Solid Glass 镜面边缘 + Morph Island 平滑形变 */}
      {isPopoverOpen && (
        <div
          ref={popoverRef}
          role="dialog"
          aria-label={t("agent.pulse.popoverAria")}
          data-testid="pulse-hud-popover"
          data-morph-island="true"
          data-compaction-pulse={isCompacting ? "true" : "false"}
          style={
            popoverOffset.shiftX !== 0 || popoverOffset.maxWidth !== null
              ? {
                  transform:
                    popoverOffset.shiftX !== 0
                      ? `translateX(${popoverOffset.shiftX}px)`
                      : undefined,
                  maxWidth:
                    popoverOffset.maxWidth !== null
                      ? `${popoverOffset.maxWidth}px`
                      : undefined,
                }
              : undefined
          }
          className="sp-solid-glass-popover sp-morph-island-shell absolute bottom-[calc(100%+8px)] right-0 z-50 w-[340px] rounded-[18px] border border-sp-line bg-sp-canvas p-1.5 text-xs text-sp-text dark:bg-sp-surface"
        >
          <div data-testid="pulse-panel-context" className="sp-morph-content-enter space-y-1.5">
            {/* 顶行托盘眉栏：上下文容量 + 真实模型徽章 */}
            <div className="flex items-center justify-between gap-2 px-2.5 pt-1.5 pb-1">
              <span className="shrink-0 text-[13px] font-semibold tracking-tight text-sp-text">
                {t("agent.pulse.contextCapacityHeading")}
              </span>
              <span
                data-testid="pulse-context-model-badge"
                title={resolvedModelBadge}
                className="sp-field-well max-w-[196px] truncate rounded-full border border-sp-line bg-sp-hover px-2 py-0.5 text-xs font-medium text-sp-text-secondary"
              >
                {resolvedModelBadge}
              </span>
            </div>

            {/* 内层纯白/碳锌实体玻璃卡片：汇总数值 + 内凹四色分段槽 + 四行图例明细 */}
            <div className="sp-solid-glass-card rounded-[13px] bg-sp-surface p-3 space-y-2.5 dark:bg-sp-card">
              {/* 汇总行：左侧 已用 XX.X%，右侧 XXK / 1.05M（带里程表平滑插值） */}
              <div className="flex items-baseline justify-between gap-2 tabular-nums">
                <span className="text-sm">
                  <strong className="font-semibold text-sp-text">
                    {t("agent.pulse.usedPctLabel", { pct: usedPctDisplay })}
                  </strong>
                </span>
                <span
                  data-testid="pulse-context-summary-ratio"
                  className="font-mono text-sp-text-muted font-medium tabular-nums"
                >
                  {usedTokensDisplay} / {formatCompactTokens(snap.maxContextTokens)}
                </span>
              </div>

              {/* 四色分段进度条（带 Solid Glass 内凹槽 .sp-meter-track 与弹簧宽度过渡） */}
              <div
                data-testid="pulse-context-segmented-bar"
                className="sp-meter-track relative flex h-2 w-full gap-0.5 overflow-hidden rounded-full bg-sp-hover"
              >
                {catList.map((cat) => {
                  const widthPct =
                    snap.currentContextTokens > 0 && cat.tokens > 0
                      ? Math.max(1.5, (cat.tokens / snap.maxContextTokens) * 100)
                      : 0;
                  return widthPct > 0 ? (
                    <div
                      key={cat.key}
                      data-testid={`pulse-bar-seg-${cat.key}`}
                      style={{
                        width: `${Math.min(100, widthPct)}%`,
                        transition: "width 420ms cubic-bezier(0.22, 1, 0.36, 1)",
                      }}
                      className={cn(
                        "h-full",
                        isCompacting ? "bg-sp-sem-emerald-dot" : cat.barClass
                      )}
                    />
                  ) : null;
                })}
              </div>

              {/* 四行图例明细 */}
              <div data-testid="pulse-context-legend" className="space-y-1.5 pt-0.5">
                {catList.map((cat) => (
                  <div
                    key={cat.key}
                    data-testid={`pulse-legend-${cat.key}`}
                    className="flex items-center justify-between gap-3 tabular-nums"
                  >
                    <span className="flex min-w-0 items-center gap-2 text-sp-text-secondary">
                      <span className={cn("h-2 w-2 shrink-0 rounded-full", cat.dotClass)} />
                      <span className="truncate">{cat.label}</span>
                    </span>
                    <span className="shrink-0 font-mono text-sp-text-secondary">
                      <strong className="font-semibold text-sp-text">
                        {formatCompactTokens(cat.tokens)}
                      </strong>
                      <span className="mx-1 text-sp-text-muted">·</span>
                      <span>
                        {formatPulsePercent(cat.tokens, snap.maxContextTokens, cat.pct)}
                      </span>
                    </span>
                  </div>
                ))}
              </div>
            </div>

            {/* 底部托盘栏：平均缓存命中率 + 压缩详情 + 固定约束 */}
            <div className="px-2.5 pt-1 pb-1 space-y-1 tabular-nums">
              <div className="flex items-center justify-between">
                <span className="text-sp-text-secondary">{t("agent.pulse.avgCacheHitLabel")}</span>
                <strong
                  data-testid="pulse-context-cache-hit-rate"
                  className="font-mono font-semibold text-sp-text"
                >
                  {cacheRateDisplay}
                </strong>
              </div>
                {compactionStatus && (
                  <div
                    data-testid="agent-compaction-details"
                    className="mt-1.5 space-y-1 border-t border-sp-line pt-1.5 text-xs text-sp-text-secondary"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span>
                        {t("agent.compaction.tokenDelta", {
                          before: formatCompactTokens(compactionStatus.before_tokens),
                          after: formatCompactTokens(compactionStatus.after_tokens),
                        })}
                      </span>
                      <span className="text-sp-text-muted">
                        {t("agent.compaction.compactedTurns", {
                          count: compactionStatus.compacted_turns,
                        })}
                      </span>
                    </div>
                    <div className="flex flex-wrap items-center gap-1.5">
                      {compactionStatus.preserved_aoi && (
                        <span className="rounded-full bg-sp-card px-2 py-0.5 text-xs text-sp-text">
                          {t("agent.compaction.preservedAoi")}
                        </span>
                      )}
                      {compactionStatus.preserved_constraints_count > 0 && (
                        <span className="rounded-full bg-sp-card px-2 py-0.5 text-xs text-sp-text">
                          {t("agent.compaction.preservedConstraints", {
                            count: compactionStatus.preserved_constraints_count,
                          })}
                        </span>
                      )}
                      {compactionStatus.preserved_mounts_count > 0 && (
                        <span className="rounded-full bg-sp-card px-2 py-0.5 text-xs text-sp-text">
                          {t("agent.compaction.preservedMounts", {
                            count: compactionStatus.preserved_mounts_count,
                          })}
                        </span>
                      )}
                    </div>
                    {compactionStatus.error_code && (
                      <div className="text-xs text-sp-danger-text">
                        {t("agent.compaction.errorCode", { code: compactionStatus.error_code })}
                      </div>
                    )}
                  </div>
                )}
                {sessionId && (
                  <div
                    data-testid="agent-pinned-constraints-section"
                    className="mt-2 space-y-1.5 border-t border-sp-line pt-2"
                  >
                    <div className="flex items-center justify-between gap-2 text-xs font-medium text-sp-text-secondary">
                      <span className="inline-flex items-center gap-1">
                        <Pin className="h-3 w-3 text-sp-accent" />
                        {t("agent.compaction.pinnedConstraintsHeading")}
                      </span>
                      <span className="font-mono text-sp-text-muted">
                        {pinnedConstraints.length}
                      </span>
                    </div>
                    {pinnedConstraints.length === 0 ? (
                      <div className="text-xs text-sp-text-muted">
                        {t("agent.compaction.pinnedConstraintsEmpty")}
                      </div>
                    ) : (
                      <ul className="max-h-28 space-y-1 overflow-y-auto">
                        {pinnedConstraints.map((c) => (
                          <li
                            key={c.id}
                            data-testid="agent-pinned-constraint-item"
                            className="flex items-start justify-between gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 text-xs text-sp-text dark:bg-sp-card"
                          >
                            <span className="min-w-0 flex-1 break-words select-text">{c.text}</span>
                            <button
                              type="button"
                              data-testid={`btn-remove-pinned-constraint-${c.id}`}
                              disabled={constraintsBusy}
                              onClick={() => void handleRemoveConstraint(c.id)}
                              aria-label={t("agent.compaction.removeConstraintBtn")}
                              title={t("agent.compaction.removeConstraintBtn")}
                              className="inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-sp-xs text-sp-text-muted hover:bg-sp-hover hover:text-sp-danger-text cursor-pointer disabled:opacity-50"
                            >
                              <X className="h-3 w-3" />
                            </button>
                          </li>
                        ))}
                      </ul>
                    )}
                    <form onSubmit={handleAddConstraint} className="flex items-center gap-1">
                      <input
                        type="text"
                        data-testid="input-pinned-constraint"
                        value={newConstraintText}
                        onChange={(e) => setNewConstraintText(e.target.value)}
                        placeholder={t("agent.compaction.pinnedConstraintPlaceholder")}
                        className="min-w-0 flex-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 text-xs text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none dark:bg-sp-card"
                      />
                      <button
                        type="submit"
                        data-testid="btn-add-pinned-constraint"
                        disabled={!newConstraintText.trim() || constraintsBusy}
                        className="inline-flex shrink-0 items-center gap-0.5 rounded-sp-sm bg-sp-accent-fill px-2 py-1 text-xs font-medium text-sp-accent-ink transition-opacity hover:opacity-90 disabled:opacity-50"
                      >
                        <Plus className="h-3 w-3" />
                        <span>{t("agent.compaction.pinConstraintBtn")}</span>
                      </button>
                    </form>
                    {constraintsError && (
                      <div className="text-xs text-sp-danger-text">{constraintsError}</div>
                    )}
                  </div>
                )}
              </div>
            </div>
        </div>
      )}
    </div>
  );
}
