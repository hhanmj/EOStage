import React, { useLayoutEffect, useRef, useState } from "react";
import { cn } from "@/lib/utils";
import { segmentGraphemes, splitFilenameMiddle } from "@/lib/filenameTruncate";

const FILE_EXTENSION_RE =
  /(?:\.geo\.[A-Za-z0-9_]{1,12}\.tiff?|\.cog\.tiff?|\.SAFE\.zip|\.tar\.(?:gz|bz2|xz|zst)|\.(?:tif|tiff|nc|h5|json|csv|xml)\.gz|\.v\d+\.\d+|\.[A-Za-z0-9]{1,10})$/i;

function splitAtCleanBoundary(
  chars: string[],
  splitAt: number,
  allowGrowTail: boolean
): [string, string] {
  let idx = splitAt;
  // Never leave leading whitespace on `tail`.
  while (idx < chars.length - 1 && /\s/.test(chars[idx]!)) {
    idx += 1;
  }
  if (allowGrowTail) {
    // For extension-preserving splits, avoid trailing whitespace on `head`
    // without slicing into the pinned extension.
    while (idx > 2 && (/\s/.test(chars[idx - 1]!) || /\s/.test(chars[idx]!))) {
      idx -= 1;
    }
  } else if (idx > 2 && /\s/.test(chars[idx - 1]!) && idx < chars.length - 1) {
    // For non-extension splits, advance one grapheme right so `tail` stays <= suffixLength
    // while avoiding trailing whitespace on `head`.
    if (!/\s/.test(chars[idx + 1]!)) {
      idx += 1;
    }
  }
  if (idx <= 0 || idx >= chars.length || /\s/.test(chars[idx]!)) {
    return [chars.join(""), ""];
  }
  return [chars.slice(0, idx).join(""), chars.slice(idx).join("")];
}

/**
 * Splits a long filename or identifier into `[head, tail]` so CSS `truncate`
 * on `head` produces true middle-ellipsis while preserving the full string in DOM
 * (for screen readers, copy-paste, and exact text assertions) and keeping the
 * extension / version / hash suffix pinned on the right without stray spaces after `…`.
 */
export function splitMiddleEllipsis(
  value: string,
  suffixLength = 12
): [string, string] {
  if (!value) return ["", ""];
  const chars = segmentGraphemes(value);
  if (chars.length <= suffixLength + 6) {
    return [value, ""];
  }
  const extMatch = FILE_EXTENSION_RE.exec(value);
  const hasExt = Boolean(extMatch && extMatch.index > 0);
  if (hasExt && extMatch) {
    const extLen = segmentGraphemes(extMatch[0]).length;
    const extraStem =
      extLen >= suffixLength - 2 ? 0 : Math.max(4, suffixLength - extLen);
    const [rawHead, rawTail] = splitFilenameMiddle(value, extraStem);
    if (rawTail) {
      const headLen = segmentGraphemes(rawHead).length;
      return splitAtCleanBoundary(chars, headLen, true);
    }
  }
  const clampedTail = Math.min(suffixLength, Math.floor(chars.length * 0.45));
  if (clampedTail <= 0 || clampedTail >= chars.length) {
    return [value, ""];
  }
  return splitAtCleanBoundary(chars, chars.length - clampedTail, false);
}

/**
 * Computes the tight pixel `maxWidth` for a truncated `head` span so CSS
 * `text-overflow: ellipsis` places `…` flush against `tail` instead of leaving
 * up to one character width of empty flex slack between `…` and `tail`.
 */
export function computeFittedHeadWidth(
  head: string,
  availableWidth: number,
  measureText: (sample: string) => number
): number | null {
  if (!head || !Number.isFinite(availableWidth) || availableWidth <= 0) {
    return null;
  }
  if (measureText(head) <= availableWidth) {
    return null;
  }
  const ellipsisWidth = measureText("\u2026");
  if (!Number.isFinite(ellipsisWidth) || ellipsisWidth <= 0) {
    return null;
  }
  if (ellipsisWidth >= availableWidth) {
    return Math.max(0, availableWidth);
  }
  const chars = segmentGraphemes(head);
  let lo = 0;
  let hi = chars.length - 1;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    const w = measureText(chars.slice(0, mid).join("")) + ellipsisWidth;
    if (w <= availableWidth) {
      lo = mid;
    } else {
      hi = mid - 1;
    }
  }
  let end = lo;
  // Strip trailing whitespace before `…` so no phantom space appears before `tail`.
  while (end > 0 && /\s/.test(chars[end - 1]!)) {
    end -= 1;
  }
  const fitted = measureText(chars.slice(0, end).join("")) + ellipsisWidth;
  if (!Number.isFinite(fitted) || fitted <= 0) {
    return null;
  }
  return Math.min(availableWidth, Math.ceil(fitted * 4) / 4 + 0.25);
}

let cachedMeasureCtx: CanvasRenderingContext2D | null | undefined;

function getTextMeasureContext(): CanvasRenderingContext2D | null {
  if (cachedMeasureCtx !== undefined) return cachedMeasureCtx;
  if (typeof document === "undefined") {
    cachedMeasureCtx = null;
    return null;
  }
  try {
    const canvas = document.createElement("canvas");
    cachedMeasureCtx = canvas.getContext("2d");
  } catch {
    cachedMeasureCtx = null;
  }
  return cachedMeasureCtx;
}

export interface MiddleTruncateTextProps {
  text: string;
  suffixLength?: number;
  className?: string;
  title?: string;
}

export function MiddleTruncateText({
  text,
  suffixLength = 12,
  className,
  title,
}: MiddleTruncateTextProps) {
  const [head, tail] = splitMiddleEllipsis(text, suffixLength);
  const rootRef = useRef<HTMLSpanElement | null>(null);
  const headRef = useRef<HTMLSpanElement | null>(null);
  const tailRef = useRef<HTMLSpanElement | null>(null);
  const [fittedHeadWidth, setFittedHeadWidth] = useState<number | null>(null);

  useLayoutEffect(() => {
    if (!tail) {
      setFittedHeadWidth(null);
      return;
    }
    const rootEl = rootRef.current;
    const headEl = headRef.current;
    const tailEl = tailRef.current;
    if (!rootEl || !headEl || !tailEl) return;

    const recalc = () => {
      const rootWidth = rootEl.getBoundingClientRect().width;
      const tailWidth = tailEl.getBoundingClientRect().width;
      const availableWidth = rootWidth - tailWidth;
      if (rootWidth <= 0 || availableWidth <= 0) {
        setFittedHeadWidth((prev) => (prev === null ? prev : null));
        return;
      }
      const ctx = getTextMeasureContext();
      if (!ctx) {
        setFittedHeadWidth((prev) => (prev === null ? prev : null));
        return;
      }
      const style = window.getComputedStyle(headEl);
      const font =
        style.font && style.font.trim().length > 0
          ? style.font
          : `${style.fontStyle || "normal"} ${style.fontWeight || "400"} ${style.fontSize || "13px"} ${style.fontFamily || "sans-serif"}`;
      ctx.font = font;
      const next = computeFittedHeadWidth(head, availableWidth, (s) => ctx.measureText(s).width);
      setFittedHeadWidth((prev) => {
        if (prev === null && next === null) return prev;
        if (prev !== null && next !== null && Math.abs(prev - next) < 0.25) return prev;
        return next;
      });
    };

    recalc();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(recalc);
    observer.observe(rootEl);
    observer.observe(tailEl);
    return () => observer.disconnect();
  }, [head, tail]);

  if (!tail) {
    return (
      <span className={cn("truncate", className)} title={title ?? text}>
        {text}
      </span>
    );
  }
  return (
    <span
      ref={rootRef}
      aria-label={text}
      className={cn("inline-flex min-w-0 max-w-full overflow-hidden items-baseline", className)}
      title={title ?? text}
    >
      <span
        ref={headRef}
        className="min-w-0 truncate"
        style={fittedHeadWidth !== null ? { maxWidth: `${fittedHeadWidth}px` } : undefined}
      >
        {head}
      </span>
      <span ref={tailRef} className="min-w-0 shrink-0 max-w-full truncate whitespace-nowrap">
        {tail}
      </span>
    </span>
  );
}
