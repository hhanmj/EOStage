import React from "react";
import { cn } from "@/lib/utils";
import { segmentGraphemes, splitFilenameMiddle } from "@/lib/filenameTruncate";

const FILE_EXTENSION_RE = /\.[A-Za-z0-9]{1,10}(?:\.[A-Za-z0-9]{1,6})?$/;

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
    const extraStem = Math.max(4, suffixLength - extLen);
    const [rawHead, rawTail] = splitFilenameMiddle(value, extraStem);
    if (rawTail) {
      const trimmedTail = rawTail.replace(/^\s+/, "");
      if (trimmedTail && trimmedTail.length < rawTail.length) {
        const shift = rawTail.length - trimmedTail.length;
        return [value.slice(0, rawHead.length + shift), trimmedTail];
      }
      return [rawHead, rawTail];
    }
  }
  const clampedTail = Math.min(suffixLength, Math.floor(chars.length * 0.45));
  if (clampedTail <= 0 || clampedTail >= chars.length) {
    return [value, ""];
  }
  let splitAt = chars.length - clampedTail;
  while (splitAt < chars.length - 1 && /\s/.test(chars[splitAt]!)) {
    splitAt += 1;
  }
  if (splitAt >= chars.length) {
    return [value, ""];
  }
  return [chars.slice(0, splitAt).join(""), chars.slice(splitAt).join("")];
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
      aria-label={text}
      className={cn("inline-flex min-w-0 max-w-full items-baseline", className)}
      title={title ?? text}
    >
      <span className="min-w-0 truncate">{head}</span>
      <span className="shrink-0 whitespace-nowrap">{tail}</span>
    </span>
  );
}
