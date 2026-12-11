import React from "react";
import { cn } from "@/lib/utils";

/**
 * Splits a long filename or identifier into `[head, tail]` so CSS `truncate`
 * on `head` produces true middle-ellipsis while preserving the full string in DOM
 * (for screen readers, copy-paste, and exact text assertions) and keeping the
 * extension / version / hash suffix pinned on the right.
 */
export function splitMiddleEllipsis(
  value: string,
  suffixLength = 12
): [string, string] {
  if (!value || value.length <= suffixLength + 6) {
    return [value, ""];
  }
  const dotIdx = value.lastIndexOf(".");
  const hasShortExt = dotIdx > 0 && value.length - dotIdx <= 8;
  const keepTail = hasShortExt
    ? Math.max(suffixLength, value.length - dotIdx + 6)
    : suffixLength;
  const clampedTail = Math.min(keepTail, Math.floor(value.length * 0.45));
  if (clampedTail <= 0 || clampedTail >= value.length) {
    return [value, ""];
  }
  const splitAt = value.length - clampedTail;
  return [value.slice(0, splitAt), value.slice(splitAt)];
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
  if (!tail) {
    return (
      <span className={cn("truncate", className)} title={title ?? text}>
        {text}
      </span>
    );
  }
  return (
    <span
      className={cn("inline-flex min-w-0 max-w-full items-baseline", className)}
      title={title ?? text}
    >
      <span className="min-w-0 truncate">{head}</span>
      <span className="shrink-0 whitespace-pre">{tail}</span>
    </span>
  );
}
