/**
 * Unicode-safe filename middle-ellipsis helpers that preserve file extensions
 * (such as `.md`, `.yaml`, `.json`, `.py`) across both ASCII and CJK names.
 */

const WIDE_CODEPOINT_RE =
  /[\u1100-\u115f\u2329\u232a\u2e80-\u303e\u3040-\u3247\u3250-\u4dbf\u4e00-\ua4cf\ua960-\ua97f\uac00-\ud7a3\uf900-\ufaff\ufe10-\ufe19\ufe30-\ufe6f\uff01-\uff60\uffe0-\uffe6]/;

const graphemeSegmenter: Intl.Segmenter | null =
  typeof Intl !== "undefined" && typeof Intl.Segmenter === "function"
    ? new Intl.Segmenter(undefined, { granularity: "grapheme" })
    : null;

/**
 * Splits a string into Unicode grapheme clusters using `Intl.Segmenter` when
 * available (falling back to `Array.from`), so combining marks (e.g. macOS NFD
 * kana dakuten `\u3099`/`\u309A`) and emoji ZWJ sequences are never split mid-cluster.
 */
export function segmentGraphemes(text: string): string[] {
  if (!text) return [];
  if (graphemeSegmenter) {
    return Array.from(graphemeSegmenter.segment(text), (seg) => seg.segment);
  }
  return Array.from(text);
}

export function estimateDisplayWidth(text: string): number {
  let width = 0;
  for (const ch of segmentGraphemes(text)) {
    const code = ch.codePointAt(0) ?? 0;
    if (code > 0xffff || WIDE_CODEPOINT_RE.test(ch)) {
      width += 2;
    } else {
      width += 1;
    }
  }
  return width;
}

const STRICT_EXT_RE = /^\.[A-Za-z0-9]{1,10}$/;
const COMPOUND_EXT_RE =
  /(?:\.geo\.[A-Za-z0-9_]{1,12}\.tiff?|\.cog\.tiff?|\.SAFE\.zip|\.tar\.(?:gz|bz2|xz|zst)|\.(?:tif|tiff|nc|h5|json|csv|xml)\.gz|\.v\d+\.\d+)$/i;

function findExtensionIndex(chars: string[], maxExtLength = 12): number {
  const joined = chars.join("");
  const compoundMatch = COMPOUND_EXT_RE.exec(joined);
  if (compoundMatch && compoundMatch.index > 0) {
    const extCharLen = segmentGraphemes(compoundMatch[0]).length;
    const compoundStart = chars.length - extCharLen;
    if (compoundStart > 0) {
      return compoundStart;
    }
  }
  const dotIdx = chars.lastIndexOf(".");
  // Leading dotfiles (e.g. `.gitignore`) are not treated as extensions.
  if (dotIdx <= 0) return -1;
  const extLen = chars.length - dotIdx;
  if (extLen < 2 || extLen > maxExtLength) return -1;
  if (!STRICT_EXT_RE.test(chars.slice(dotIdx).join(""))) return -1;
  return dotIdx;
}

/**
 * Splits a filename into `[head, tail]` for CSS middle-ellipsis rendering:
 * `<span class="truncate">{head}</span><span class="shrink-0">{tail}</span>`.
 *
 * When a file has an extension (e.g. `.md`) and is long enough to risk
 * truncation, `tail` is guaranteed to end with the full extension so it can
 * never be clipped off on the right edge, while `head + tail === filename`.
 */
export function splitFilenameMiddle(
  filename: string,
  extraStemChars = 4,
): [head: string, tail: string] {
  if (!filename) return ["", ""];
  const chars = segmentGraphemes(filename);
  const totalWidth = estimateDisplayWidth(filename);
  const dotIdx = findExtensionIndex(chars);

  if (dotIdx > 0) {
    // Short names like `SKILL.md` or `fields.md` do not need splitting.
    if (totalWidth <= 10 || dotIdx <= 2) {
      return [filename, ""];
    }
    const extChars = chars.slice(dotIdx);
    const stemLen = dotIdx;
    // Always leave at least 2 graphemes in `head` and preserve at most ~60% of the stem in `tail`.
    const maxStemInTail = Math.max(0, Math.min(extraStemChars, stemLen - 2, Math.floor(stemLen * 0.6)));
    const splitAt = dotIdx - maxStemInTail;
    const head = chars.slice(0, splitAt).join("");
    const tail = chars.slice(splitAt).join("");
    if (!head || !tail.endsWith(extChars.join(""))) {
      return [filename, ""];
    }
    return [head, tail];
  }

  if (totalWidth <= 16 || chars.length <= 10) {
    return [filename, ""];
  }
  const keepTail = Math.min(8, Math.max(4, Math.floor(chars.length * 0.4)));
  const splitAt = chars.length - keepTail;
  return [chars.slice(0, splitAt).join(""), chars.slice(splitAt).join("")];
}

/**
 * Formats a filename with a literal middle ellipsis (`...` / U+2026) when its
 * estimated display width exceeds `maxDisplayWidth`, always preserving the full
 * extension (such as `.md`) for both English and CJK filenames.
 */
export function formatFilenameMiddleEllipsis(
  filename: string,
  maxDisplayWidth = 24,
): string {
  if (!filename) return "";
  const chars = segmentGraphemes(filename);
  if (estimateDisplayWidth(filename) <= maxDisplayWidth) {
    return filename;
  }

  const dotIdx = findExtensionIndex(chars);
  const ellipsis = "\u2026";
  const ellipsisWidth = 1;
  const budget = Math.max(4, maxDisplayWidth - ellipsisWidth);

  if (dotIdx > 0) {
    const ext = chars.slice(dotIdx).join("");
    const extWidth = estimateDisplayWidth(ext);
    const stemChars = chars.slice(0, dotIdx);
    const remaining = budget - extWidth;
    if (remaining <= 2) {
      // Keep at least the first character plus the full extension.
      return `${stemChars[0] ?? ""}${ellipsis}${ext}`;
    }

    // Reserve roughly a third of the remaining stem budget for trailing context before the extension.
    const desiredTailStemWidth = Math.max(2, Math.floor(remaining * 0.35));
    let tailStemWidth = 0;
    let tailStart = stemChars.length;
    while (tailStart > 1) {
      const ch = stemChars[tailStart - 1];
      const w = estimateDisplayWidth(ch);
      if (tailStemWidth + w > desiredTailStemWidth) break;
      tailStemWidth += w;
      tailStart -= 1;
    }

    const headBudget = Math.max(1, remaining - tailStemWidth);
    let headWidth = 0;
    let headEnd = 0;
    while (headEnd < tailStart) {
      const ch = stemChars[headEnd];
      const w = estimateDisplayWidth(ch);
      if (headWidth + w > headBudget && headEnd > 0) break;
      headWidth += w;
      headEnd += 1;
    }

    return `${stemChars.slice(0, headEnd).join("")}${ellipsis}${stemChars.slice(tailStart).join("")}${ext}`;
  }

  const tailBudget = Math.max(2, Math.floor(budget * 0.4));
  let tailWidth = 0;
  let tailStart = chars.length;
  while (tailStart > 1) {
    const ch = chars[tailStart - 1];
    const w = estimateDisplayWidth(ch);
    if (tailWidth + w > tailBudget) break;
    tailWidth += w;
    tailStart -= 1;
  }

  const headBudget = Math.max(1, budget - tailWidth);
  let headWidth = 0;
  let headEnd = 0;
  while (headEnd < tailStart) {
    const ch = chars[headEnd];
    const w = estimateDisplayWidth(ch);
    if (headWidth + w > headBudget && headEnd > 0) break;
    headWidth += w;
    headEnd += 1;
  }

  return `${chars.slice(0, headEnd).join("")}${ellipsis}${chars.slice(tailStart).join("")}`;
}
