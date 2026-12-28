import React, { forwardRef, useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import { shouldDegradeToPlainText, tokenizeCodeLines, type CodeLanguage, type CodeTokenKind } from "./liteSyntaxTokenizer.ts";
import type { LineDiffHunk } from "../../../shell/api/codeRunnerTypes.ts";

export interface LiteCodeEditorHandle { focusLine: (lineNumber: number) => void; }

export interface LiteCodeEditorProps {
  value: string;
  onChange: (next: string) => void;
  language: CodeLanguage;
  readOnly?: boolean;
  diagnosticLines?: ReadonlyMap<number, "error" | "warn">;
  onRunShortcut?: () => void;
  viewMode?: "edit" | "diff";
  diffHunks?: LineDiffHunk[] | null;
  ariaLabel?: string;
  emptyDiffText?: string;
}

const LINE_HEIGHT_PX = 20;
const INDENT = "    ";
const SHARED_CODE_CLASS = "font-mono text-xs leading-[20px] tracking-normal whitespace-pre";
const CODE_FONT_STYLE: React.CSSProperties = { tabSize: 4, fontVariantLigatures: "none" };
const TOKEN_COLOR: Record<CodeTokenKind, React.CSSProperties | undefined> = {
  plain: undefined,
  keyword: { color: "var(--sp-code-kw)" },
  string: { color: "var(--sp-code-str)" },
  comment: { color: "var(--sp-code-comment)" },
  number: { color: "var(--sp-code-num)" },
  fn: { color: "var(--sp-code-fn)" },
};

export const LiteCodeEditor = forwardRef<LiteCodeEditorHandle, LiteCodeEditorProps>(function LiteCodeEditor(
  {
    value, onChange, language, readOnly = false, diagnosticLines, onRunShortcut,
    viewMode = "edit", diffHunks = null, ariaLabel = "Code editor", emptyDiffText = "No changes",
  },
  ref,
) {
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const preRef = useRef<HTMLPreElement | null>(null);
  const gutterRef = useRef<HTMLDivElement | null>(null);
  const rafIdRef = useRef<number | null>(null);
  const [focusedLine, setFocusedLine] = useState<number | null>(null);
  const [viewport, setViewport] = useState<{ w: number; h: number } | null>(null);

  const isPlainFallback = useMemo(() => shouldDegradeToPlainText(value), [value]);
  const tokenizedLines = useMemo(
    () => (isPlainFallback ? null : tokenizeCodeLines(value, language)),
    [isPlainFallback, value, language],
  );
  const lineCount = tokenizedLines ? tokenizedLines.length : value.split("\n").length;

  const scheduleFrame = useCallback((fn: () => void): number => (
    typeof window.requestAnimationFrame === "function" ? window.requestAnimationFrame(fn) : window.setTimeout(fn, 0)
  ), []);

  const syncScroll = useCallback(() => {
    if (rafIdRef.current !== null) return;
    rafIdRef.current = scheduleFrame(() => {
      rafIdRef.current = null;
      const ta = textareaRef.current;
      if (!ta) return;
      if (preRef.current) { preRef.current.scrollTop = ta.scrollTop; preRef.current.scrollLeft = ta.scrollLeft; }
      if (gutterRef.current) gutterRef.current.scrollTop = ta.scrollTop;
    });
  }, [scheduleFrame]);

  useEffect(() => {
    const ta = textareaRef.current;
    if (!ta) return;
    const measure = () => {
      if (ta.clientWidth > 0 && ta.clientHeight > 0) {
        setViewport((prev) => (prev && prev.w === ta.clientWidth && prev.h === ta.clientHeight ? prev : { w: ta.clientWidth, h: ta.clientHeight }));
      }
    };
    measure();
    if (typeof ResizeObserver === "function") {
      const ro = new ResizeObserver(measure);
      ro.observe(ta);
      return () => ro.disconnect();
    }
    return undefined;
  }, [value, viewMode]);

  useEffect(() => () => {
    if (rafIdRef.current === null) return;
    if (typeof window.cancelAnimationFrame === "function") window.cancelAnimationFrame(rafIdRef.current);
    else window.clearTimeout(rafIdRef.current);
  }, []);

  useImperativeHandle(ref, () => ({
    focusLine(lineNumber: number) {
      const clamped = Math.max(1, Math.min(lineNumber, Math.max(1, lineCount)));
      setFocusedLine(clamped);
      const ta = textareaRef.current;
      if (!ta) return;
      const lines = value.split("\n");
      let offset = 0;
      for (let i = 0; i < clamped - 1 && i < lines.length; i += 1) offset += lines[i].length + 1;
      ta.focus();
      ta.setSelectionRange(offset, offset + (lines[clamped - 1]?.length ?? 0));
      const top = Math.max(0, (clamped - 3) * LINE_HEIGHT_PX);
      ta.scrollTop = top;
      if (preRef.current) preRef.current.scrollTop = top;
      if (gutterRef.current) gutterRef.current.scrollTop = top;
    },
  }), [lineCount, value]);

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") { e.preventDefault(); onRunShortcut?.(); return; }
    if (readOnly || e.key !== "Tab") return;
    e.preventDefault();
    const ta = e.currentTarget;
    const start = ta.selectionStart ?? 0;
    const end = ta.selectionEnd ?? 0;

    if (!e.shiftKey && start === end) {
      onChange(value.slice(0, start) + INDENT + value.slice(end));
      scheduleFrame(() => ta.setSelectionRange(start + INDENT.length, start + INDENT.length));
      return;
    }

    const lineStart = value.lastIndexOf("\n", Math.max(0, start - 1)) + 1;
    const lineEndIdx = value.indexOf("\n", end);
    const lineEnd = lineEndIdx === -1 ? value.length : lineEndIdx;
    let firstDelta = 0;
    let totalDelta = 0;
    const updated = value.slice(lineStart, lineEnd).split("\n").map((ln, idx) => {
      if (e.shiftKey) {
        const m = ln.match(/^( {1,4}|\t)/);
        if (!m) return ln;
        if (idx === 0) firstDelta = -m[0].length;
        totalDelta -= m[0].length;
        return ln.slice(m[0].length);
      }
      if (idx === 0) firstDelta = INDENT.length;
      totalDelta += INDENT.length;
      return INDENT + ln;
    });
    onChange(value.slice(0, lineStart) + updated.join("\n") + value.slice(lineEnd));
    scheduleFrame(() => {
      const nextStart = Math.max(lineStart, start + firstDelta);
      ta.setSelectionRange(nextStart, Math.max(nextStart, end + totalDelta));
    });
  };

  if (viewMode === "diff") {
    const hunks = diffHunks ?? [];
    return (
      <div className="h-full w-full overflow-auto bg-sp-surface font-mono text-xs leading-[20px]" data-testid="lite-code-editor-diff" style={CODE_FONT_STYLE}>
        {hunks.length === 0 ? (
          <div className="px-3 py-4 text-xs text-sp-text-muted">{emptyDiffText}</div>
        ) : hunks.map((hunk, hIdx) => (
          <div key={`${hunk.old_start}-${hunk.new_start}-${hIdx}`} className="border-b border-sp-divider last:border-b-0">
            <div className="bg-sp-surface-muted px-3 py-0.5 text-xs text-sp-text-muted">
              @@ -{hunk.old_start},{hunk.old_count} +{hunk.new_start},{hunk.new_count} @@
            </div>
            {hunk.lines.map((line, lIdx) => {
              const cls = line.kind === "added" ? "bg-sp-success-bg text-sp-success-text" : line.kind === "removed" ? "bg-sp-danger-bg text-sp-danger-text" : "text-sp-text";
              return (
                <div key={lIdx} className={`flex min-w-max items-stretch ${cls}`} data-diff-kind={line.kind}>
                  <span className="w-9 shrink-0 select-none px-1.5 text-right text-xs text-sp-text-muted">{line.old_line ?? ""}</span>
                  <span className="w-9 shrink-0 select-none border-r border-sp-divider px-1.5 text-right text-xs text-sp-text-muted">{line.new_line ?? ""}</span>
                  <span className="w-5 shrink-0 select-none text-center text-xs font-semibold">{line.kind === "added" ? "+" : line.kind === "removed" ? "-" : " "}</span>
                  <span className="whitespace-pre pr-3">{line.text || " "}</span>
                </div>
              );
            })}
          </div>
        ))}
      </div>
    );
  }

  return (
    <div className="relative flex h-full w-full overflow-hidden bg-sp-surface" data-testid="lite-code-editor" data-focused-line={focusedLine ?? ""} data-plain-fallback={isPlainFallback ? "true" : "false"}>
      <div ref={gutterRef} aria-hidden="true" style={viewport ? { height: viewport.h } : undefined} className="w-11 shrink-0 select-none overflow-hidden border-r border-sp-divider bg-sp-surface-muted py-2 text-right font-mono text-xs leading-[20px] text-sp-text-muted">
        {Array.from({ length: lineCount }, (_, idx) => {
          const ln = idx + 1;
          const diag = diagnosticLines?.get(ln);
          const cls = diag === "error"
            ? "border-l-2 border-sp-danger-strong bg-sp-danger-bg text-sp-danger-text font-semibold"
            : diag === "warn"
              ? "border-l-2 border-sp-warning-text bg-sp-warning-bg text-sp-warning-text font-semibold"
              : focusedLine === ln
                ? "border-l-2 border-sp-accent bg-sp-selected text-sp-text font-medium"
                : "border-l-2 border-transparent";
          return <div key={ln} className={`h-[20px] pr-2 pl-1 ${cls}`} data-line-number={ln} data-diagnostic={diag ?? undefined}>{ln}</div>;
        })}
      </div>

      <div className="relative min-w-0 flex-1 overflow-hidden">
        <pre ref={preRef} aria-hidden="true" className={`pointer-events-none absolute top-0 left-0 m-0 overflow-hidden px-3 py-2 text-sp-text ${SHARED_CODE_CLASS}`} style={viewport ? { ...CODE_FONT_STYLE, width: viewport.w, height: viewport.h } : { ...CODE_FONT_STYLE, inset: 0 }}>
          {isPlainFallback ? (value ? (value.endsWith("\n") ? `${value}\u200b` : value) : " ") : tokenizedLines!.map((tokens, idx) => {
            const ln = idx + 1;
            const diag = diagnosticLines?.get(ln);
            const tint = diag === "error" ? "bg-sp-danger-bg/60" : diag === "warn" ? "bg-sp-warning-bg/60" : focusedLine === ln ? "bg-sp-selected/60" : "";
            return (
              <span key={ln} className={`block min-h-[20px] min-w-full w-max ${tint}`}>
                {tokens.length === 0 ? "\u200b" : tokens.map((tok, tIdx) => <span key={tIdx} style={TOKEN_COLOR[tok.kind]}>{tok.text}</span>)}
              </span>
            );
          })}
        </pre>

        <textarea
          ref={textareaRef}
          value={value}
          onChange={(e) => { setFocusedLine(null); onChange(e.target.value); }}
          onScroll={syncScroll}
          onKeyDown={handleKeyDown}
          readOnly={readOnly}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          autoComplete="off"
          aria-label={ariaLabel}
          data-testid="lite-code-editor-textarea"
          className={`relative z-10 h-full w-full resize-none overflow-auto bg-transparent px-3 py-2 text-transparent caret-sp-text outline-none selection:bg-sp-accent/25 ${SHARED_CODE_CLASS}`}
          style={CODE_FONT_STYLE}
        />
      </div>
    </div>
  );
});
