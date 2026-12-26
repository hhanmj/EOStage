import { useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown, ChevronUp, Terminal } from "lucide-react";
import { useI18n } from "@/i18n";
import { normalizePipelineLogStage } from "@/shell/api/insarMintpy";
import { cn } from "@/lib/utils";
import { sanitizePipelineLogLine } from "@/lib/insarPipelineFormatting";

export interface InsarLogDrawerProps {
  logs: readonly string[];
  logsByStep?: ReadonlyArray<{ step: string; line: string }>;
  workspaceDir: string | null;
  selectedStageKey: string;
  emptyLabel?: string;
  defaultFilterMode?: "all" | "stage";
  onExpandedChange?: (expanded: boolean) => void;
}

export function InsarLogDrawer({
  logs,
  logsByStep,
  workspaceDir,
  selectedStageKey,
  emptyLabel,
  defaultFilterMode = "all",
  onExpandedChange,
}: InsarLogDrawerProps) {
  const { t } = useI18n();
  const [expanded, setExpanded] = useState(false);
  const [filterMode, setFilterMode] = useState<"all" | "stage">(defaultFilterMode);
  const bodyRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    setFilterMode(defaultFilterMode);
  }, [defaultFilterMode, selectedStageKey]);

  const taggedEntries = useMemo(() => {
    const nonEmptyTail = logs.filter((line) => typeof line === "string" && line.length > 0);
    const hasTagged = Boolean(logsByStep && logsByStep.length > 0);
    // A partial streaming snapshot must never shadow the full backend logs.
    const allModePrefersTail =
      filterMode === "all" && nonEmptyTail.length > (logsByStep?.length ?? 0);
    if (hasTagged && !allModePrefersTail && logsByStep) {
      return logsByStep.map((item) => ({
        step: item.step,
        ...sanitizePipelineLogLine(item.line, workspaceDir),
      }));
    }
    return nonEmptyTail.map((line) => {
      const match = /^\[([a-z_]+)\]/.exec(line);
      return {
        step: match ? normalizePipelineLogStage(match[1]) : null,
        ...sanitizePipelineLogLine(line, workspaceDir),
      };
    });
  }, [logs, logsByStep, workspaceDir, filterMode]);

  const visibleLogs = useMemo(() => {
    if (filterMode === "all") return taggedEntries;
    const target = selectedStageKey.toLowerCase();
    return taggedEntries.filter((entry) => {
      if (entry.step !== null) {
        return entry.step.toLowerCase() === target;
      }
      return entry.text.toLowerCase().includes(target);
    });
  }, [filterMode, selectedStageKey, taggedEntries]);

  const latest = taggedEntries[taggedEntries.length - 1] ?? null;
  const latestVisible = visibleLogs[visibleLogs.length - 1] ?? null;
  const stageEmptyText = t("panels.hyp3.pipelineLogsEmptyForStage");
  const headerEntry = filterMode === "stage" ? latestVisible : latest;
  const headerText =
    filterMode === "stage"
      ? (latestVisible?.text ?? stageEmptyText)
      : (latest?.text ?? (emptyLabel ?? t("panels.hyp3.pipelineLogsEmpty")));

  useEffect(() => {
    if (!expanded) return;
    const el = bodyRef.current;
    if (!el) return;
    // Instant jump avoids WKWebView blank paint frames during smooth-scroll on flex children.
    el.scrollTop = el.scrollHeight;
  }, [expanded, visibleLogs.length]);

  return (
    <div
      data-testid="insar-log-drawer"
      data-expanded={expanded ? "true" : "false"}
      className="shrink-0 border-t border-sp-line bg-sp-canvas flex flex-col"
    >
      {/* 1-line collapsed header bar (32px height) */}
      <div className="h-8 shrink-0 px-3 flex items-center justify-between gap-2 min-w-0">
        <div className="flex items-center gap-2 min-w-0 flex-1">
          <Terminal className="h-3.5 w-3.5 text-sp-text-muted shrink-0" strokeWidth={1.75} />
          <span className="font-mono text-xs text-sp-text-secondary truncate min-w-0 flex-1">
            {headerText}
          </span>
          {headerEntry?.utmNote && (
            <span className="hidden sm:inline-block rounded-sp-sm bg-sp-warning-bg px-1.5 py-0 text-xs text-sp-warning-text shrink-0 whitespace-nowrap">
              {headerEntry.utmNote}
            </span>
          )}
        </div>

        <div className="flex items-center gap-2 shrink-0">
          {expanded && (
            <div className="flex items-center gap-1">
              <button
                type="button"
                data-testid="insar-log-filter-all"
                onClick={() => setFilterMode("all")}
                className={cn(
                  "rounded-sp-sm px-1.5 py-0.5 text-xs cursor-pointer transition-colors whitespace-nowrap",
                  filterMode === "all"
                    ? "bg-sp-selected font-semibold text-sp-text"
                    : "text-sp-text-muted hover:text-sp-text"
                )}
              >
                {t("panels.hyp3.pipelineLogsFilterAll")}
              </button>
              <button
                type="button"
                data-testid="insar-log-filter-stage"
                onClick={() => setFilterMode("stage")}
                className={cn(
                  "rounded-sp-sm px-1.5 py-0.5 text-xs cursor-pointer transition-colors whitespace-nowrap",
                  filterMode === "stage"
                    ? "bg-sp-selected font-semibold text-sp-text"
                    : "text-sp-text-muted hover:text-sp-text"
                )}
              >
                {t("panels.hyp3.pipelineLogsFilterCurrent")}
              </button>
            </div>
          )}

          <span className="font-mono text-xs text-sp-text-muted tabular-nums whitespace-nowrap">
            {t("panels.hyp3.pipelineLogsCountSuffix", {
              count: String(filterMode === "stage" ? visibleLogs.length : taggedEntries.length),
            })}
          </span>
          <button
            type="button"
            data-testid="insar-log-drawer-toggle-btn"
            aria-expanded={expanded}
            onClick={() => {
              const next = !expanded;
              setExpanded(next);
              onExpandedChange?.(next);
            }}
            className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover cursor-pointer whitespace-nowrap"
          >
            <span>
              {expanded
                ? t("panels.hyp3.pipelineLogsCollapseBtn")
                : t("panels.hyp3.pipelineLogsExpandBtn")}
            </span>
            {expanded ? (
              <ChevronDown className="h-3 w-3" strokeWidth={1.75} />
            ) : (
              <ChevronUp className="h-3 w-3" strokeWidth={1.75} />
            )}
          </button>
        </div>
      </div>

      {/* Expandable sanitized log body */}
      {expanded && (
        <div
          ref={bodyRef}
          data-testid="insar-log-drawer-body"
          className="h-[208px] shrink-0 overflow-y-auto overflow-x-hidden border-t border-sp-line bg-sp-canvas px-3 py-2 font-mono text-xs text-sp-text-secondary space-y-0.5"
        >
          {visibleLogs.length === 0 ? (
            <div data-testid="insar-log-drawer-empty" className="text-sp-text-muted">
              {filterMode === "stage"
                ? stageEmptyText
                : (emptyLabel ?? t("panels.hyp3.pipelineLogsEmpty"))}
            </div>
          ) : (
            visibleLogs.map((entry, idx) => (
              <div key={idx} className="whitespace-pre-wrap break-all leading-[19px]">
                {entry.text}
                {entry.utmNote && (
                  <span className="ml-2 inline-block rounded-sp-sm bg-sp-warning-bg px-1.5 py-0 font-sans text-xs text-sp-warning-text">
                    {entry.utmNote}
                  </span>
                )}
              </div>
            ))
          )}
        </div>
      )}
    </div>
  );
}
