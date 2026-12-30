/**
 * AgentThinkingCard.tsx
 * Live ticking & auto-collapsing reasoning trace card for Agent 2.0.
 * Incorporates Kokonut UI per-character wave animation (blur-free for CJK)
 * with explicit `prefers-reduced-motion` support.
 *
 * Strict visibility invariant:
 * Returns `null` when `status !== "thinking"` AND `(thinkingText?.trim().length ?? 0) === 0`
 * so non-thinking turns NEVER render a bogus `已思考 0.0 秒` badge.
 */

import React, { useEffect, useMemo, useRef, useState } from "react";
import { Brain, ChevronRight, Wrench } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { CollapsiblePanel } from "@/components/ui/CollapsiblePanel";
import type { AgentStepDetailMode } from "@/lib/performanceAndUsagePrefs";
import { EO_MONOCHROME_ICON_CLASS } from "./agentToolSemantics";

export interface TurnWorkClockParams {
  startedAtMs: number;
  nowMs: number;
  pausedAccumMs?: number;
  pauseStartedAtMs?: number | null;
  frozenAtMs?: number | null;
}

/**
 * 计算排除挂起等待期（确认/问答）与取消冻结时刻后的外层有效工作时长（毫秒）。
 */
export function computeEffectiveWorkElapsedMs({
  startedAtMs,
  nowMs,
  pausedAccumMs = 0,
  pauseStartedAtMs = null,
  frozenAtMs = null,
}: TurnWorkClockParams): number {
  if (!Number.isFinite(startedAtMs) || startedAtMs <= 0) return 0;
  const effectiveNow =
    typeof frozenAtMs === "number" && Number.isFinite(frozenAtMs) && frozenAtMs > 0
      ? frozenAtMs
      : typeof pauseStartedAtMs === "number" &&
          Number.isFinite(pauseStartedAtMs) &&
          pauseStartedAtMs > 0
        ? pauseStartedAtMs
        : nowMs;
  const safePaused = Number.isFinite(pausedAccumMs) ? Math.max(0, pausedAccumMs) : 0;
  return Math.max(0, effectiveNow - startedAtMs - safePaused);
}

/**
 * 数学不变量：内层思考展示时长严格不大于外层已工作时长（displayedThinkingMs <= displayedWorkMs）。
 */
export function clampThinkingDurationMs(
  rawThinkingMs: number,
  maxDurationMs?: number | null
): number {
  const safeRaw = Number.isFinite(rawThinkingMs) ? Math.max(0, rawThinkingMs) : 0;
  if (
    typeof maxDurationMs === "number" &&
    Number.isFinite(maxDurationMs) &&
    maxDurationMs >= 0
  ) {
    return Math.min(safeRaw, maxDurationMs);
  }
  return safeRaw;
}

export interface OuterWorkClockRef {
  startedAtMs: number;
  pausedAccumMs?: number;
  pauseStartedAtMs?: number | null;
  frozenAtMs?: number | null;
}

export interface AgentThinkingCardProps {
  status: "thinking" | "done" | "idle";
  thinkingText?: string | null;
  startedAtMs?: number | null;
  durationMs?: number | null;
  /** 外层轮次是否处于活跃读秒态；为 false 时强制停止内层跳秒并收敛为静态态 */
  outerActive?: boolean;
  /** 外层已工作时长上界（毫秒）；传入后严格保证 displayedThinkingMs <= maxDurationMs */
  maxDurationMs?: number | null;
  /** 与外层共享的时钟参数，用于在活跃读秒期间逐帧保证 displayedThinkingMs <= displayedWorkMs */
  outerWorkClock?: OuterWorkClockRef | null;
  /** 当模型未返回推理正文但有真实耗时时，是否渲染紧凑的顶部用时标题（无空展开箭头） */
  showElapsedWithoutText?: boolean;
  /** 是否嵌入在轮次统一「工作中 / 已工作」时间线内部（每个思考块可独立展开/收起，完成后按步骤设置自动收起） */
  embeddedInTurn?: boolean;
  /** 设置中的工作步骤显示模式：detailed 保持展开，concise 思考完成后自动收起 */
  stepDetailMode?: AgentStepDetailMode;
  defaultExpanded?: boolean;
  onExpandedChange?: (expanded: boolean) => void;
  onStop?: () => void;
  className?: string;
}

const WAVE_STEP_SEC = 0.07;
const WAVE_PERIOD_SEC = 1.55;

type TranslateFn = ReturnType<typeof useI18n>["t"];

/**
 * 统一思考与过程耗时格式化（秒 / 分+秒 / 小时+分+秒）：
 * - `< 60s`：`3.6 秒`（保留 0.1s 细腻度）
 * - `1m .. 59m59s`：`32 分 47 秒`（秒数固定两位补零 `00..59`，杜绝 `9 秒 -> 10 秒` 频繁跳宽）
 * - `>= 1h`：`1 小时 02 分 05 秒`（分钟与秒数均两位补零）
 */
export function formatThinkingElapsed(
  ms: number,
  translate: TranslateFn,
  isLive: boolean = false
): string {
  const safeMs = Number.isFinite(ms) ? Math.max(0, ms) : 0;
  if (safeMs < 60_000) {
    const secs = isLive
      ? Math.max(0, safeMs / 1000).toFixed(1)
      : Math.max(0.1, safeMs / 1000).toFixed(1);
    return translate("agent.thinking.durationSec", { seconds: secs });
  }
  const totalSec = Math.floor(safeMs / 1000);
  if (totalSec < 3600) {
    const minutes = Math.floor(totalSec / 60);
    const seconds = String(totalSec % 60).padStart(2, "0");
    return translate("agent.thinking.durationMinSec", { minutes, seconds });
  }
  const hours = Math.floor(totalSec / 3600);
  const minutes = String(Math.floor((totalSec % 3600) / 60)).padStart(2, "0");
  const seconds = String(totalSec % 60).padStart(2, "0");
  return translate("agent.thinking.durationHourMinSec", { hours, minutes, seconds });
}

/**
 * 极简工作详情顶栏专用的整秒时长格式化（无小数跳动噪音）：
 * - `< 60s`：`24 秒` / `24s`
 * - `1m..59m59s`：`1 分 20 秒` / `1m 20s`
 * - `>= 1h`：`1 小时 02 分 05 秒` / `1h 02m 05s`
 */
export function formatWorkElapsed(
  ms: number,
  translate: TranslateFn,
  isLive: boolean = false
): string {
  const safeMs = Number.isFinite(ms) ? Math.max(0, ms) : 0;
  const totalSec = isLive
    ? Math.floor(safeMs / 1000)
    : Math.max(1, Math.round(safeMs / 1000));
  if (totalSec < 60) {
    return translate("agent.thinking.durationSec", { seconds: String(totalSec) });
  }
  if (totalSec < 3600) {
    const minutes = Math.floor(totalSec / 60);
    const seconds = String(totalSec % 60).padStart(2, "0");
    return translate("agent.thinking.durationMinSec", { minutes, seconds });
  }
  const hours = Math.floor(totalSec / 3600);
  const minutes = String(Math.floor((totalSec % 3600) / 60)).padStart(2, "0");
  const seconds = String(totalSec % 60).padStart(2, "0");
  return translate("agent.thinking.durationHourMinSec", { hours, minutes, seconds });
}

/**
 * 将计时字符串中的纯数字片段锁定在等宽定宽盒（`calc(Nch + 1px)`）内渲染：
 * - 完整保持 `textContent` 不变（无额外空格，屏幕阅读器与文本断言完全兼容）；
 * - 隔离 CJK 与 ASCII 数字混排时的字体回退重排，确保 `0..9` 跳字时后续整行文字 `0.00px` 零抖动。
 */
export function renderWidthLockedTimerText(text: string): React.ReactNode {
  const parts = text.split(/(\d+(?:\.\d+)?)/g);
  return parts.map((part, idx) => {
    if (!part) return null;
    if (/^\d+(?:\.\d+)?$/.test(part)) {
      return (
        <span
          key={idx}
          data-timer-digits=""
          className={cn(
            "inline-block font-mono tabular-nums whitespace-nowrap align-baseline",
            part.includes(".") ? "text-right" : "text-center",
          )}
          style={{
            minWidth: part.includes(".") ? "4.5ch" : undefined,
            width: `calc(${part.length}ch + 1px)`,
          }}
        >
          {part}
        </span>
      );
    }
    return <React.Fragment key={idx}>{part}</React.Fragment>;
  });
}

function computeWavePhaseBaseSec(): number {
  if (typeof performance !== "undefined" && typeof performance.now === "function") {
    return -((performance.now() / 1000) % WAVE_PERIOD_SEC);
  }
  return 0;
}

function prefersReducedMotion(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  try {
    return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  } catch {
    return false;
  }
}

function extractLatestReasoningLine(text: string): string | null {
  if (!text) return null;
  const lines = text
    .split(/\r?\n/)
    .map((l) => l.replace(/^[#>*\-\d.\s]+/, "").trim())
    .filter((l) => l.length > 0);
  if (lines.length === 0) return null;
  const last = lines[lines.length - 1];
  return last.length > 56 ? `${last.slice(0, 56)}…` : last;
}

export function AgentThinkingCard({
  status,
  thinkingText,
  startedAtMs,
  durationMs,
  outerActive,
  maxDurationMs,
  outerWorkClock,
  showElapsedWithoutText = false,
  embeddedInTurn = false,
  stepDetailMode = "concise",
  defaultExpanded,
  onExpandedChange,
  onStop: _onStop,
  className,
}: AgentThinkingCardProps) {
  const { t } = useI18n();
  const trimmedText = typeof thinkingText === "string" ? thinkingText.trim() : "";
  const effectiveStatus: AgentThinkingCardProps["status"] =
    status === "thinking" && outerActive === false ? "done" : status;
  const isThinking = effectiveStatus === "thinking";

  const mountStartRef = useRef<number>(Date.now());
  const wavePhaseBaseRef = useRef<number>(computeWavePhaseBaseSec());
  const prevThinkingRef = useRef<boolean>(isThinking);
  const userPinnedRef = useRef<boolean>(false);

  const [expanded, setExpanded] = useState<boolean>(() => {
    if (defaultExpanded !== undefined) return defaultExpanded;
    if (isThinking) return true;
    return embeddedInTurn && stepDetailMode === "detailed";
  });
  const onExpandedChangeRef = useRef(onExpandedChange);
  onExpandedChangeRef.current = onExpandedChange;

  useEffect(() => {
    onExpandedChangeRef.current?.(expanded);
  }, [expanded]);

  const effectiveStartMs =
    typeof startedAtMs === "number" && Number.isFinite(startedAtMs) && startedAtMs > 0
      ? startedAtMs
      : mountStartRef.current;

  const computeCapAt = (nowMs: number): number | null => {
    let cap: number | null =
      typeof maxDurationMs === "number" && Number.isFinite(maxDurationMs) && maxDurationMs >= 0
        ? maxDurationMs
        : null;
    if (outerWorkClock && outerWorkClock.startedAtMs > 0) {
      const outerElapsed = computeEffectiveWorkElapsedMs({
        startedAtMs: outerWorkClock.startedAtMs,
        nowMs,
        pausedAccumMs: outerWorkClock.pausedAccumMs,
        pauseStartedAtMs: outerWorkClock.pauseStartedAtMs,
        frozenAtMs: outerWorkClock.frozenAtMs,
      });
      if (isThinking) {
        cap =
          typeof maxDurationMs === "number" && Number.isFinite(maxDurationMs) && maxDurationMs >= 0
            ? Math.max(outerElapsed, maxDurationMs)
            : outerElapsed;
      } else {
        cap = cap === null ? outerElapsed : Math.min(cap, outerElapsed);
      }
    }
    return cap;
  };

  const computeNowRawThinkingMs = (nowMs: number, allowWallClockFallback: boolean): number => {
    if (typeof durationMs === "number" && Number.isFinite(durationMs) && durationMs >= 0) {
      return durationMs;
    }
    const hasFrozenBoundary = Boolean(
      (outerWorkClock?.frozenAtMs && outerWorkClock.frozenAtMs > 0) ||
        (outerWorkClock?.pauseStartedAtMs && outerWorkClock.pauseStartedAtMs > 0)
    );
    if (!allowWallClockFallback && !hasFrozenBoundary) {
      return 0;
    }
    const effectiveNow =
      outerWorkClock?.frozenAtMs && outerWorkClock.frozenAtMs > 0
        ? outerWorkClock.frozenAtMs
        : outerWorkClock?.pauseStartedAtMs && outerWorkClock.pauseStartedAtMs > 0
          ? outerWorkClock.pauseStartedAtMs
          : nowMs;
    const pausedDeduct =
      outerWorkClock &&
      outerWorkClock.startedAtMs > 0 &&
      effectiveStartMs <= outerWorkClock.startedAtMs
        ? outerWorkClock.pausedAccumMs ?? 0
        : 0;
    return Math.max(0, effectiveNow - effectiveStartMs - pausedDeduct);
  };

  const [liveElapsedMs, setLiveElapsedMs] = useState<number>(() => {
    const now = Date.now();
    return clampThinkingDurationMs(computeNowRawThinkingMs(now, isThinking), computeCapAt(now));
  });

  const [frozenElapsedMs, setFrozenElapsedMs] = useState<number | null>(() => {
    if (typeof durationMs === "number" && Number.isFinite(durationMs) && durationMs >= 0) {
      return clampThinkingDurationMs(durationMs, computeCapAt(Date.now()));
    }
    return null;
  });

  const reducedMotion = prefersReducedMotion();

  useEffect(() => {
    const prev = prevThinkingRef.current;
    prevThinkingRef.current = isThinking;

    if (isThinking && !prev) {
      mountStartRef.current =
        typeof startedAtMs === "number" && Number.isFinite(startedAtMs) && startedAtMs > 0
          ? startedAtMs
          : Date.now();
      if (!userPinnedRef.current && defaultExpanded === undefined) {
        setExpanded(true);
      }
    } else if (prev && !isThinking) {
      const now = Date.now();
      const raw =
        typeof durationMs === "number" && Number.isFinite(durationMs) && durationMs >= 0
          ? durationMs
          : computeNowRawThinkingMs(now, true);
      const clamped = clampThinkingDurationMs(raw, computeCapAt(now));
      setFrozenElapsedMs(clamped);
      setLiveElapsedMs(clamped);
      if (!userPinnedRef.current && defaultExpanded === undefined) {
        setExpanded(embeddedInTurn && stepDetailMode === "detailed");
      }
    }
  }, [defaultExpanded, durationMs, effectiveStartMs, embeddedInTurn, isThinking, maxDurationMs, outerWorkClock, startedAtMs, stepDetailMode]);

  useEffect(() => {
    if (embeddedInTurn && !isThinking && !userPinnedRef.current && defaultExpanded === undefined) {
      setExpanded(stepDetailMode === "detailed");
    }
  }, [defaultExpanded, embeddedInTurn, isThinking, stepDetailMode]);

  useEffect(() => {
    if (!isThinking) return;
    const now0 = Date.now();
    const currentElapsed = clampThinkingDurationMs(computeNowRawThinkingMs(now0, true), computeCapAt(now0));
    const tickIntervalMs = reducedMotion || currentElapsed >= 60_000 ? 500 : 100;
    const updateTick = () => {
      const now = Date.now();
      setLiveElapsedMs(clampThinkingDurationMs(computeNowRawThinkingMs(now, true), computeCapAt(now)));
    };
    updateTick();
    const id = setInterval(updateTick, tickIntervalMs);
    return () => clearInterval(id);
  }, [durationMs, effectiveStartMs, isThinking, maxDurationMs, outerWorkClock, reducedMotion, liveElapsedMs >= 60_000]);

  const latestLinePreview = useMemo(
    () => (isThinking && !expanded ? extractLatestReasoningLine(trimmedText) : null),
    [expanded, isThinking, trimmedText]
  );

  const hasPositiveDuration =
    typeof durationMs === "number" && Number.isFinite(durationMs) && durationMs > 0;

  if (!isThinking && trimmedText.length === 0 && !(showElapsedWithoutText && hasPositiveDuration)) {
    return null;
  }

  const rawResolvedMs =
    typeof durationMs === "number" && Number.isFinite(durationMs) && durationMs >= 0
      ? durationMs
      : isThinking
        ? liveElapsedMs
        : frozenElapsedMs ?? liveElapsedMs;
  const resolvedMs = clampThinkingDurationMs(rawResolvedMs, computeCapAt(Date.now()));

  const formattedDuration = formatThinkingElapsed(resolvedMs, t, isThinking);

  const timerLabel = isThinking
    ? t("agent.thinking.liveDuration", { duration: formattedDuration })
    : t("agent.thinking.doneDuration", { duration: formattedDuration });

  const handleToggle = () => {
    userPinnedRef.current = true;
    setExpanded((prev) => !prev);
  };

  if (!isThinking && trimmedText.length === 0) {
    return (
      <div
        data-testid="agent-thinking-card"
        data-thinking-status={effectiveStatus}
        data-thinking-ms={Math.round(resolvedMs)}
        data-expanded="false"
        data-reduced-motion={reducedMotion ? "true" : "false"}
        className={cn("inline-flex items-center gap-1.5 text-xs text-sp-text-muted w-fit select-none", className)}
      >
        <Brain className={cn("h-3.5 w-3.5 shrink-0 stroke-[1.6]", EO_MONOCHROME_ICON_CLASS)} />
        <span className="tabular-nums">{renderWidthLockedTimerText(timerLabel)}</span>
      </div>
    );
  }

  // 嵌入在轮次极简垂直时间线内部时：统一 14px 单色 Brain 图标 + 简洁「思考 / Reasoning」行，点击在导轨内柔和展开正文
  if (embeddedInTurn) {
    const inlineLabel = isThinking
      ? t("agent.thinking.timelineThinkingLive")
      : t("agent.thinking.timelineReasoningLabel");
    const firstReasoningLine = trimmedText.split(/\r?\n/).find((l) => l.trim().length > 0)?.trim();
    const tooltipText = firstReasoningLine ? `${inlineLabel}: ${firstReasoningLine}` : inlineLabel;
    const canToggleBody = trimmedText.length > 0;
    return (
      <div
        data-testid="agent-thinking-card"
        data-timeline-kind="reasoning"
        data-thinking-status={effectiveStatus}
        data-thinking-ms={Math.round(resolvedMs)}
        data-expanded={expanded ? "true" : "false"}
        data-reduced-motion={reducedMotion ? "true" : "false"}
        className={cn("flex flex-col w-full select-text", className)}
      >
        {canToggleBody ? (
          <button
            type="button"
            data-testid="agent-thinking-toggle"
            aria-expanded={expanded}
            aria-label={
              expanded ? t("agent.thinking.collapseAria") : t("agent.thinking.expandAria")
            }
            title={tooltipText}
            onClick={handleToggle}
            className={cn(
              "group inline-flex items-center gap-2 min-h-[26px] py-0.5 px-1.5 -ml-1.5 rounded-md text-left w-fit max-w-full select-none cursor-pointer",
              "text-[12.5px] leading-5 text-zinc-600 dark:text-zinc-400",
              "hover:text-zinc-900 dark:hover:text-zinc-200",
              "hover:bg-black/[0.03] dark:hover:bg-white/[0.04]",
              "transition-colors duration-150"
            )}
          >
            <Brain
              className={cn(
                "h-3.5 w-3.5 shrink-0 stroke-[1.7] text-zinc-500 dark:text-zinc-400",
                isThinking && !reducedMotion && "animate-pulse"
              )}
              aria-hidden="true"
            />
            <span className="truncate">{inlineLabel}</span>
            <ChevronRight
              className={cn(
                "h-3 w-3 shrink-0 text-zinc-400 dark:text-zinc-500 group-hover:text-zinc-600 dark:group-hover:text-zinc-300",
                !reducedMotion && "transition-transform duration-150",
                expanded && "rotate-90"
              )}
              aria-hidden="true"
            />
          </button>
        ) : (
          <div
            title={tooltipText}
            className="inline-flex items-center gap-2 min-h-[26px] py-0.5 text-[12.5px] leading-5 text-zinc-600 dark:text-zinc-400 select-none"
          >
            <Brain
              className={cn(
                "h-3.5 w-3.5 shrink-0 stroke-[1.7] text-zinc-500 dark:text-zinc-400",
                isThinking && !reducedMotion && "animate-pulse"
              )}
              aria-hidden="true"
            />
            <span className="truncate">{inlineLabel}</span>
          </div>
        )}
        <CollapsiblePanel open={expanded && canToggleBody}>
          <div
            data-testid="agent-thinking-body"
            className="ml-[22px] pt-1 pb-2 max-h-60 overflow-y-auto text-[12px] leading-[1.68] text-zinc-600 dark:text-zinc-400 whitespace-pre-wrap break-words select-text"
          >
            {trimmedText}
          </div>
        </CollapsiblePanel>
      </div>
    );
  }

  // Split `"思考中 · 1.6 秒"` into wave head (`"思考中"`) + steady tabular suffix (`" · 1.6 秒"`)
  const dotSepIdx = isThinking ? timerLabel.indexOf(" · ") : -1;
  const waveHead = dotSepIdx > 0 ? timerLabel.slice(0, dotSepIdx) : null;
  const timerTail = dotSepIdx > 0 ? timerLabel.slice(dotSepIdx) : timerLabel;

  return (
    <div
      data-testid="agent-thinking-card"
      data-thinking-status={effectiveStatus}
      data-thinking-ms={Math.round(resolvedMs)}
      data-expanded={expanded ? "true" : "false"}
      data-reduced-motion={reducedMotion ? "true" : "false"}
      className={cn("flex flex-col gap-1 w-full", className)}
    >
      <div className="flex items-center gap-2 min-w-0">
        <button
          type="button"
          data-testid="agent-thinking-toggle"
          onClick={handleToggle}
          aria-expanded={expanded}
          aria-label={expanded ? t("agent.thinking.collapseAria") : t("agent.thinking.expandAria")}
          className="cds-btn-squish inline-flex items-center gap-1.5 h-7 px-2 -ml-2 rounded-md text-xs text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover transition-colors duration-fast ease-sp cursor-pointer shrink-0 select-none"
        >
          <ChevronRight
            className={cn(
              "h-3.5 w-3.5 text-sp-text-muted shrink-0",
              !reducedMotion && "transition-transform duration-fast ease-sp",
              expanded && "rotate-90"
            )}
          />
          <Brain
            className={cn(
              "h-3.5 w-3.5 shrink-0 stroke-[1.6]",
              EO_MONOCHROME_ICON_CLASS
            )}
          />
          {isThinking && (
            <span
              data-testid="thinking-quiet-dots"
              data-glyph-mode="wave"
              className="timeline-quiet-dots"
              aria-hidden="true"
            >
              <span />
              <span />
              <span />
            </span>
          )}
          <span className="font-medium tabular-nums">
            {waveHead ? (
              <>
                {Array.from(waveHead).map((ch, idx) => (
                  <span
                    key={idx}
                    className={cn(!reducedMotion && "sp-ai-char-wave")}
                    style={
                      !reducedMotion
                        ? {
                            animationDelay: `${(
                              wavePhaseBaseRef.current +
                              idx * WAVE_STEP_SEC
                            ).toFixed(2)}s`,
                          }
                        : undefined
                    }
                  >
                    {ch === " " ? "\u00A0" : ch}
                  </span>
                ))}
                <span>{renderWidthLockedTimerText(timerTail)}</span>
              </>
            ) : (
              renderWidthLockedTimerText(timerLabel)
            )}
          </span>
        </button>

        {latestLinePreview && (
          <span className="truncate text-xs text-sp-text-muted select-none flex-1 min-w-0">
            {latestLinePreview}
          </span>
        )}
      </div>

      <CollapsiblePanel open={expanded && trimmedText.length > 0}>
        <div
          data-testid="agent-thinking-body"
          className="ml-2.5 border-l-[1.5px] border-sp-line pl-3.5 py-1 max-h-56 overflow-y-auto text-xs leading-[1.65] text-sp-text-secondary whitespace-pre-wrap break-words select-text"
        >
          {trimmedText}
        </div>
      </CollapsiblePanel>
    </div>
  );
}

export interface UnifiedTurnProcessHeaderProps {
  turnKey: string;
  isActive: boolean;
  /** 等待用户确认/问答挂起态：暂停活跃读秒，不将等待发呆计入工作时长 */
  isPaused?: boolean;
  /** 用户已点击停止：前端立即进入冻结/取消中态，计时器立刻静止 */
  isCancelling?: boolean;
  /** 累计挂起毫秒数（用于扣除等待发呆时长） */
  pausedAccumMs?: number;
  /** 当前挂起起点时间戳（毫秒） */
  pauseStartedAtMs?: number | null;
  /** 点击停止时的冻结时间戳（毫秒） */
  frozenAtMs?: number | null;
  isExpanded: boolean;
  onToggle: () => void;
  onStop?: () => void;
  startedAtMs?: number | null;
  durationMs?: number | null;
  toolStepCount: number;
  runningToolHint?: string | null;
  latestActionSummary?: string | null;
  liveSummaryPreview?: string | null;
  /** True when resuming after an inline question card within the same turn. */
  isContinuation?: boolean;
  className?: string;
}

/**
 * 极简工作详情顶栏与折叠触发行：
 * - 顶行仅展示平静克制的累计工作时长（「已工作 1 分 20 秒」/「Worked 1m 20s」），不含任何步骤计数；
 * - 挂起等待确认/问答或点击停止后：立刻静止读秒，不再将发呆等待计入已工作时长；
 * - 下方紧贴单行可折叠摘要行（14px 单色 Wrench + 最新/当前操作摘要 + 右侧折叠箭头）。
 */
export function UnifiedTurnProcessHeader({
  turnKey,
  isActive,
  isPaused = false,
  isCancelling = false,
  pausedAccumMs = 0,
  pauseStartedAtMs = null,
  frozenAtMs = null,
  isExpanded,
  onToggle,
  onStop: _onStop,
  startedAtMs,
  durationMs,
  toolStepCount,
  runningToolHint,
  latestActionSummary,
  liveSummaryPreview,
  isContinuation = false,
  className,
}: UnifiedTurnProcessHeaderProps) {
  const { t } = useI18n();
  const mountStartRef = useRef<number>(Date.now());
  const reducedMotion = prefersReducedMotion();
  const effectiveActive = isActive && !isPaused && !isCancelling;

  const effectiveStartMs =
    typeof startedAtMs === "number" && Number.isFinite(startedAtMs) && startedAtMs > 0
      ? startedAtMs
      : mountStartRef.current;

  const computeElapsedNow = () =>
    computeEffectiveWorkElapsedMs({
      startedAtMs: effectiveStartMs,
      nowMs: Date.now(),
      pausedAccumMs,
      pauseStartedAtMs,
      frozenAtMs,
    });

  const validDurationMs =
    typeof durationMs === "number" && Number.isFinite(durationMs) && durationMs > 0
      ? durationMs
      : 0;

  const [liveElapsedMs, setLiveElapsedMs] = useState<number>(() => {
    if (effectiveActive) {
      return computeElapsedNow();
    }
    if ((isPaused && pauseStartedAtMs != null) || (isCancelling && frozenAtMs != null)) {
      return computeElapsedNow();
    }
    return validDurationMs;
  });
  const [livePeak, setLivePeak] = useState<{ startMs: number; peakMs: number }>(() => ({
    startMs: effectiveStartMs,
    peakMs: effectiveActive ? computeElapsedNow() : 0,
  }));

  const isMultiMinute = liveElapsedMs >= 60_000;

  useEffect(() => {
    if (!effectiveActive) {
      if ((isPaused && pauseStartedAtMs != null) || (isCancelling && frozenAtMs != null)) {
        const frozen = computeElapsedNow();
        setLiveElapsedMs(frozen);
        setLivePeak((prev) => ({
          startMs: effectiveStartMs,
          peakMs: prev.startMs === effectiveStartMs ? Math.max(prev.peakMs, frozen) : frozen,
        }));
      }
      return;
    }
    const tickIntervalMs = reducedMotion || isMultiMinute ? 500 : 250;
    const updateTick = () => {
      const next = computeElapsedNow();
      setLiveElapsedMs(next);
      setLivePeak((prev) => ({
        startMs: effectiveStartMs,
        peakMs: prev.startMs === effectiveStartMs ? Math.max(prev.peakMs, next) : next,
      }));
    };
    updateTick();
    const id = setInterval(updateTick, tickIntervalMs);
    return () => clearInterval(id);
  }, [effectiveStartMs, effectiveActive, frozenAtMs, isCancelling, isMultiMinute, isPaused, pauseStartedAtMs, pausedAccumMs, reducedMotion]);

  const peakForRunMs = livePeak.startMs === effectiveStartMs ? livePeak.peakMs : 0;
  const resolvedMs = effectiveActive
    ? Math.max(liveElapsedMs, peakForRunMs)
    : isPaused || isCancelling
      ? Math.max(liveElapsedMs, peakForRunMs, validDurationMs)
      : Math.max(validDurationMs, peakForRunMs);

  const formattedDuration = formatWorkElapsed(resolvedMs, t, effectiveActive);
  const elapsedHeaderText =
    isContinuation && effectiveActive && resolvedMs < 1000
      ? t("agent.thinking.continuingLivePlaceholder")
      : t(
          isContinuation
            ? "agent.thinking.continuedDuration"
            : "agent.thinking.workedDuration",
          { duration: formattedDuration }
        );

  const trimmedRunning = runningToolHint?.trim() || null;
  const trimmedLatest = latestActionSummary?.trim() || null;
  const trimmedPreview = liveSummaryPreview?.trim() || null;

  const summaryLabel = isCancelling
    ? t("agent.thinking.timelineCancellingSummary")
    : isPaused
      ? t("agent.thinking.timelinePausedSummary")
      : effectiveActive && trimmedRunning
        ? trimmedRunning
        : trimmedLatest
          ? trimmedLatest
          : effectiveActive && trimmedPreview
            ? trimmedPreview
            : toolStepCount > 0
              ? t("agent.thinking.timelineDefaultSummary")
              : t("agent.thinking.timelineReasoningOnlySummary");

  return (
    <div
      data-testid="agent-turn-process-header"
      className={cn("flex flex-col gap-0.5 w-full min-w-0 select-none", className)}
    >
      <div
        data-testid="agent-turn-elapsed-header"
        data-work-ms={Math.round(resolvedMs)}
        className="text-xs leading-5 font-normal tabular-nums text-zinc-500 dark:text-zinc-400"
      >
        {renderWidthLockedTimerText(elapsedHeaderText)}
      </div>
      <button
        type="button"
        data-testid="agent-turn-process-toggle"
        data-turn-key={turnKey}
        data-turn-active={effectiveActive ? "true" : "false"}
        data-turn-paused={isPaused ? "true" : "false"}
        data-turn-cancelling={isCancelling ? "true" : "false"}
        data-turn-continuation={isContinuation ? "true" : "false"}
        data-work-ms={Math.round(resolvedMs)}
        aria-expanded={isExpanded}
        title={summaryLabel}
        onClick={onToggle}
        className={cn(
          "group inline-flex items-center gap-2 min-h-[26px] py-0.5 px-1.5 -ml-1.5 rounded-md text-left max-w-full w-fit min-w-0 select-none cursor-pointer",
          "text-[12.5px] leading-5 text-zinc-700 dark:text-zinc-300",
          "hover:text-zinc-900 dark:hover:text-zinc-100",
          "hover:bg-black/[0.03] dark:hover:bg-white/[0.04]",
          "transition-colors duration-150"
        )}
      >
        <Wrench
          className="h-3.5 w-3.5 shrink-0 stroke-[1.7] text-zinc-500 dark:text-zinc-400 group-hover:text-zinc-700 dark:group-hover:text-zinc-200 transition-colors"
          aria-hidden="true"
        />
        <span
          data-testid="agent-turn-summary-label"
          className="truncate min-w-0 font-normal"
        >
          {summaryLabel}
        </span>
        <ChevronRight
          className={cn(
            "h-3 w-3 shrink-0 text-zinc-400 dark:text-zinc-500 group-hover:text-zinc-600 dark:group-hover:text-zinc-300",
            !reducedMotion && "transition-transform duration-150",
            isExpanded && "rotate-90"
          )}
          aria-hidden="true"
        />
      </button>
    </div>
  );
}

export interface TurnLiveStatusFooterProps {
  isActive: boolean;
  isPaused?: boolean;
  isCancelling?: boolean;
  liveReasoningText?: string | null;
  onInspectLive?: () => void;
  className?: string;
}

/**
 * 轮次活跃流式阶段的平静底部状态行：
 * - 运行中：单色 Brain 图标 + 轻柔脉动「思考中 / Thinking」+ 右侧箭头（点击可就地查看实时推理流）；
 * - 完成后：彻底隐藏，不残留任何占位高度或边框。
 */
export function TurnLiveStatusFooter({
  isActive,
  isPaused = false,
  isCancelling = false,
  liveReasoningText,
  onInspectLive,
  className,
}: TurnLiveStatusFooterProps) {
  const { t } = useI18n();
  const reducedMotion = prefersReducedMotion();
  const [expanded, setExpanded] = useState(false);
  const effectiveActive = isActive && !isPaused && !isCancelling;

  useEffect(() => {
    if (!effectiveActive) {
      setExpanded(false);
    }
  }, [effectiveActive]);

  if (!effectiveActive) return null;

  const trimmedLiveText = (liveReasoningText ?? "").trim();
  const hasExpandableLiveText = trimmedLiveText.length > 0;
  const isInteractive = hasExpandableLiveText || Boolean(onInspectLive);
  const label = t("agent.thinking.timelineThinkingLive");

  const handleClick = () => {
    if (hasExpandableLiveText) {
      setExpanded((prev) => !prev);
    } else if (onInspectLive) {
      onInspectLive();
    }
  };

  return (
    <div
      data-testid="agent-turn-live-status-footer"
      className={cn("flex flex-col w-full pt-0.5 select-none", className)}
    >
      {isInteractive ? (
        <button
          type="button"
          data-testid="agent-turn-live-status-toggle"
          aria-expanded={hasExpandableLiveText ? expanded : undefined}
          title={label}
          onClick={handleClick}
          className={cn(
            "group inline-flex items-center gap-2 min-h-[26px] py-0.5 px-1.5 -ml-1.5 rounded-md text-left w-fit max-w-full cursor-pointer",
            "text-[12.5px] leading-5 text-zinc-500 dark:text-zinc-400",
            "hover:text-zinc-800 dark:hover:text-zinc-200",
            "hover:bg-black/[0.03] dark:hover:bg-white/[0.04]",
            "transition-colors duration-150"
          )}
        >
          <Brain
            className={cn(
              "h-3.5 w-3.5 shrink-0 stroke-[1.7] text-zinc-500 dark:text-zinc-400",
              !reducedMotion && "animate-pulse"
            )}
            aria-hidden="true"
          />
          <span className={cn(!reducedMotion && "animate-pulse")}>{label}</span>
          <ChevronRight
            className={cn(
              "h-3 w-3 shrink-0 text-zinc-400 dark:text-zinc-500 group-hover:text-zinc-600 dark:group-hover:text-zinc-300",
              !reducedMotion && "transition-transform duration-150",
              hasExpandableLiveText && expanded && "rotate-90"
            )}
            aria-hidden="true"
          />
        </button>
      ) : (
        <div
          data-testid="agent-turn-live-status-indicator"
          title={label}
          className="inline-flex items-center gap-2 min-h-[26px] py-0.5 text-[12.5px] leading-5 text-zinc-500 dark:text-zinc-400 select-none"
        >
          <Brain
            className={cn(
              "h-3.5 w-3.5 shrink-0 stroke-[1.7] text-zinc-500 dark:text-zinc-400",
              !reducedMotion && "animate-pulse"
            )}
            aria-hidden="true"
          />
          <span className={cn(!reducedMotion && "animate-pulse")}>{label}</span>
        </div>
      )}
      {expanded && hasExpandableLiveText && (
        <div
          data-testid="agent-turn-live-reasoning-stream"
          className="ml-[22px] pt-1 pb-1.5 max-h-48 overflow-y-auto text-[12px] leading-[1.68] text-zinc-600 dark:text-zinc-400 whitespace-pre-wrap break-words select-text"
        >
          {trimmedLiveText}
        </div>
      )}
    </div>
  );
}
