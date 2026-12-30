import React from "react";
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
      className={cn("inline-flex min-w-0 max-w-full overflow-hidden items-baseline", className)}
      title={title ?? text}
    >
      <span className="min-w-0 truncate">{head}</span>
      <span className="min-w-0 shrink-0 max-w-full truncate whitespace-nowrap">{tail}</span>
    </span>
  );
}
