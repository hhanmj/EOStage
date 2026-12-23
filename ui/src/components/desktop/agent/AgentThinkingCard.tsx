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
import { Brain, ChevronRight } from "lucide-react";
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

  const computeNowRawThinkingMs = (nowMs: number): number => {
    if (typeof durationMs === "number" && Number.isFinite(durationMs) && durationMs >= 0) {
      return durationMs;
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
    return clampThinkingDurationMs(computeNowRawThinkingMs(now), computeCapAt(now));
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
          : computeNowRawThinkingMs(now);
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
    const currentElapsed = clampThinkingDurationMs(computeNowRawThinkingMs(now0), computeCapAt(now0));
    const tickIntervalMs = reducedMotion || currentElapsed >= 60_000 ? 500 : 100;
    const updateTick = () => {
      const now = Date.now();
      setLiveElapsedMs(clampThinkingDurationMs(computeNowRawThinkingMs(now), computeCapAt(now)));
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

  // 嵌入在轮次统一「工作中 / 已工作」时间线内部时：每个思考块可独立点击展开/收起，思考中展开、完成后按步骤模式收起
  if (embeddedInTurn) {
    const inlineLabel = isThinking
      ? t("agent.thinking.inlineThinkingLive", { duration: formattedDuration })
      : resolvedMs > 0
        ? t("agent.thinking.inlineDurationLabel", { duration: formattedDuration })
        : t("agent.thinking.inlineStepNoTime");
    const canToggleBody = trimmedText.length > 0;
    return (
      <div
        data-testid="agent-thinking-card"
        data-thinking-status={effectiveStatus}
        data-thinking-ms={Math.round(resolvedMs)}
        data-expanded={expanded ? "true" : "false"}
        data-reduced-motion={reducedMotion ? "true" : "false"}
        className={cn("flex flex-col gap-1 px-1.5 py-0.5 text-xs w-full select-text", className)}
      >
        {canToggleBody ? (
          <button
            type="button"
            data-testid="agent-thinking-toggle"
            aria-expanded={expanded}
            aria-label={
              expanded ? t("agent.thinking.collapseAria") : t("agent.thinking.expandAria")
            }
            onClick={handleToggle}
            className="inline-flex items-center gap-1.5 h-6 px-1.5 -ml-1.5 rounded-md text-xs text-sp-text-muted hover:text-sp-text hover:bg-sp-hover transition-colors duration-fast ease-sp cursor-pointer w-fit max-w-full select-none"
          >
            <ChevronRight
              className={cn(
                "h-3 w-3 text-sp-text-muted shrink-0",
                !reducedMotion && "transition-transform duration-fast ease-sp",
                expanded && "rotate-90"
              )}
            />
            <Brain
              className={cn("h-3.5 w-3.5 shrink-0 stroke-[1.6]", EO_MONOCHROME_ICON_CLASS)}
            />
            <span className="tabular-nums">{renderWidthLockedTimerText(inlineLabel)}</span>
          </button>
        ) : (
          <div className="flex items-center gap-1.5 h-6 text-xs text-sp-text-muted select-none">
            <Brain
              className={cn("h-3.5 w-3.5 shrink-0 stroke-[1.6]", EO_MONOCHROME_ICON_CLASS)}
            />
            <span className="tabular-nums">{renderWidthLockedTimerText(inlineLabel)}</span>
          </div>
        )}
        <CollapsiblePanel open={expanded && canToggleBody}>
          <div
            data-testid="agent-thinking-body"
            className="ml-2 border-l-[1.5px] border-sp-line pl-3.5 py-1 max-h-56 overflow-y-auto text-xs leading-[1.65] text-sp-text-secondary whitespace-pre-wrap break-words select-text"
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
  liveSummaryPreview?: string | null;
  /** True when resuming after an inline question card within the same turn. */
  isContinuation?: boolean;
  className?: string;
}

/**
 * 轮次级统一的「工作中 / 已工作」总收纳开关：
 * - 执行中：单色 Brain 图标 + 柔和逐字波浪「工作中 · X.X 秒」+ 正在执行的工具简述；
 * - 挂起等待确认/问答或点击停止后：立刻静止读秒，不再将发呆等待计入已工作时长；
 * - 完成后：将思考与全部工具执行步骤一并收纳为单行「已工作 X.X 秒 · N 个步骤」，点击一键展开平铺时间线。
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
  liveSummaryPreview,
  isContinuation = false,
  className,
}: UnifiedTurnProcessHeaderProps) {
  const { t } = useI18n();
  const mountStartRef = useRef<number>(Date.now());
  const wavePhaseBaseRef = useRef<number>(computeWavePhaseBaseSec());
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

  const [liveElapsedMs, setLiveElapsedMs] = useState<number>(() => {
    if (!effectiveActive && typeof durationMs === "number" && Number.isFinite(durationMs) && durationMs > 0) {
      return durationMs;
    }
    return computeElapsedNow();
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
    const tickIntervalMs = reducedMotion || isMultiMinute ? 500 : 100;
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
      ? Math.max(
          liveElapsedMs,
          peakForRunMs,
          typeof durationMs === "number" && Number.isFinite(durationMs) && durationMs > 0
            ? durationMs
            : 0
        )
      : typeof durationMs === "number" && Number.isFinite(durationMs) && durationMs > 0
        ? Math.max(durationMs, peakForRunMs)
        : peakForRunMs > 0
          ? peakForRunMs
          : liveElapsedMs > 0
            ? liveElapsedMs
            : 0;

  const formattedDuration = effectiveActive
    ? formatThinkingElapsed(resolvedMs, t, true)
    : resolvedMs > 0
      ? formatThinkingElapsed(resolvedMs, t, false)
      : null;

  const liveFullLabel = effectiveActive
    ? t(
        isContinuation
          ? "agent.thinking.continuingLiveDuration"
          : "agent.thinking.workingLiveDuration",
        {
          duration: formattedDuration ?? formatThinkingElapsed(0, t, true),
        }
      )
    : "";
  const dotSepIdx = effectiveActive ? liveFullLabel.indexOf(" · ") : -1;
  const waveHead = dotSepIdx > 0 ? liveFullLabel.slice(0, dotSepIdx) : null;
  const timerTail = dotSepIdx > 0 ? liveFullLabel.slice(dotSepIdx) : liveFullLabel;

  const settledLabel = !effectiveActive
    ? toolStepCount > 0
      ? formattedDuration
        ? t(
            isContinuation
              ? "agent.thinking.continuedDurationWithSteps"
              : "agent.thinking.workedDurationWithSteps",
            {
              duration: formattedDuration,
              count: toolStepCount,
            }
          )
        : t(
            isContinuation
              ? "agent.thinking.continuedStepsOnly"
              : "agent.thinking.workedStepsOnly",
            { count: toolStepCount }
          )
      : t(
          isContinuation
            ? "agent.thinking.continuedDuration"
            : "agent.thinking.workedDuration",
          {
            duration: formattedDuration ?? formatThinkingElapsed(100, t, false),
          }
        )
    : "";

  return (
    <div className={cn("flex items-center justify-between gap-2 w-full min-w-0", className)}>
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
        onClick={onToggle}
        className="cds-btn-squish inline-flex items-center gap-1.5 h-7 px-2 -ml-2 rounded-md text-xs text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover transition-colors duration-fast ease-sp cursor-pointer max-w-full w-fit min-w-0 select-none"
      >
        <ChevronRight
          className={cn(
            "h-3.5 w-3.5 text-sp-text-muted shrink-0",
            !reducedMotion && "transition-transform duration-fast ease-sp",
            isExpanded && "rotate-90"
          )}
        />
        <Brain
          className={cn("h-3.5 w-3.5 shrink-0 stroke-[1.6]", EO_MONOCHROME_ICON_CLASS)}
        />
        {effectiveActive && (
          <span
            data-testid="turn-process-quiet-dots"
            data-glyph-mode="wave"
            className="timeline-quiet-dots"
            aria-hidden="true"
          >
            <span />
            <span />
            <span />
          </span>
        )}
        <span className="font-medium tabular-nums shrink-0">
          {effectiveActive ? (
            waveHead ? (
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
              renderWidthLockedTimerText(liveFullLabel)
            )
          ) : (
            renderWidthLockedTimerText(settledLabel)
          )}
        </span>
        {effectiveActive && runningToolHint ? (
          <span className="truncate text-sp-text-muted">
            {t("agent.thinking.liveRunningTool", { tool: runningToolHint })}
          </span>
        ) : effectiveActive && !isExpanded && liveSummaryPreview ? (
          <span className="truncate text-sp-text-muted">{liveSummaryPreview}</span>
        ) : null}
      </button>
    </div>
  );
}
