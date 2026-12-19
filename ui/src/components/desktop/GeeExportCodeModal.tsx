import React, { useEffect, useMemo, useState } from "react";
import { Check, Code2, Copy, Download, Play, X } from "lucide-react";
import { useI18n } from "@/i18n";
import {
  buildGeeSelectionExport,
  type GeeExportFormat,
  type GeeSelectionExportInput,
} from "@/lib/geeCodeExport";

export interface GeeExportCodeModalProps {
  open: boolean;
  input: GeeSelectionExportInput | null;
  initialFormat?: GeeExportFormat;
  onClose: () => void;
  onSendToScriptInspect?: (pythonCode: string) => void;
}

const EXPORT_FORMATS: readonly GeeExportFormat[] = [
  "gee_python",
  "gee_javascript",
  "csv",
  "json",
];

function getFormatLabelKey(format: GeeExportFormat) {
  switch (format) {
    case "gee_python":
      return "geeExport.formatPython" as const;
    case "gee_javascript":
      return "geeExport.formatJavaScript" as const;
    case "csv":
      return "geeExport.formatCsv" as const;
    case "json":
      return "geeExport.formatJson" as const;
  }
}

export const GeeExportCodeModal: React.FC<GeeExportCodeModalProps> = ({
  open,
  input,
  initialFormat = "gee_python",
  onClose,
  onSendToScriptInspect,
}) => {
  const { t } = useI18n();
  const [format, setFormat] = useState<GeeExportFormat>(initialFormat);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (open) {
      setFormat(initialFormat);
      setCopied(false);
    }
  }, [open, initialFormat]);

  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [open, onClose]);

  const result = useMemo(() => {
    if (!open || !input) {
      return { artifact: null, error: null as string | null };
    }
    try {
      return {
        artifact: buildGeeSelectionExport(input, format),
        error: null as string | null,
      };
    } catch (err) {
      return {
        artifact: null,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }, [open, input, format]);

  if (!open || !input) {
    return null;
  }

  const handleCopy = async () => {
    if (!result.artifact) return;
    try {
      await navigator.clipboard.writeText(result.artifact.content);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      setCopied(false);
    }
  };

  const handleDownload = () => {
    if (!result.artifact) return;
    const blob = new Blob([result.artifact.content], {
      type: result.artifact.mimeType,
    });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = result.artifact.filename;
    document.body.appendChild(anchor);
    anchor.click();
    anchor.remove();
    URL.revokeObjectURL(url);
  };

  const canSendToInspect =
    format === "gee_python" &&
    Boolean(onSendToScriptInspect) &&
    Boolean(result.artifact?.content);

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4"
      onClick={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={t("geeExport.title")}
        data-testid="gee-export-code-modal"
        className="flex max-h-[85vh] w-full max-w-3xl flex-col overflow-hidden rounded-sp-lg border border-sp-line bg-sp-surface shadow-xl"
      >
        <div className="flex items-start justify-between gap-3 border-b border-sp-divider px-4 py-3">
          <div className="flex items-start gap-2.5 min-w-0">
            <Code2 className="mt-0.5 h-4 w-4 shrink-0 text-sp-accent" />
            <div className="min-w-0">
              <h2 className="text-sm font-semibold text-sp-text">
                {t("geeExport.title")}
              </h2>
              <p className="mt-0.5 text-xs text-sp-text-muted">
                {t("geeExport.subtitle")}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label={t("geeExport.closeBtn")}
            className="rounded-sp-sm p-1 text-sp-text-muted hover:bg-sp-surface-muted hover:text-sp-text"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-sp-divider bg-sp-surface-muted px-4 py-2 text-xs">
          <div className="flex flex-wrap items-center gap-1.5" role="tablist">
            {EXPORT_FORMATS.map((fmt) => {
              const active = format === fmt;
              return (
                <button
                  key={fmt}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  onClick={() => {
                    setFormat(fmt);
                    setCopied(false);
                  }}
                  className={
                    active
                      ? "rounded-sp-sm border border-sp-accent/40 bg-sp-accent/10 px-2.5 py-1 font-semibold text-sp-accent"
                      : "rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-sp-text-secondary hover:text-sp-text"
                  }
                >
                  {t(getFormatLabelKey(fmt))}
                </button>
              );
            })}
          </div>
          <div className="flex flex-wrap items-center gap-2 text-sp-text-secondary">
            <span className="font-mono text-[11px] text-sp-text">
              {input.datasetId}
            </span>
            <span className="text-sp-text-muted">
              {input.startDate}..{input.endDate}
            </span>
            <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-[11px]">
              {result.artifact && result.artifact.sceneCount > 0
                ? t("geeExport.sceneCountLabel", {
                    count: result.artifact.sceneCount,
                  })
                : t("geeExport.conditionOnlyLabel")}
            </span>
          </div>
        </div>

        <div className="min-h-0 flex-1 overflow-auto p-4">
          {result.error ? (
            <div className="rounded-sp-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-500">
              {t("geeExport.errorPrefix", { message: result.error })}
            </div>
          ) : (
            <pre
              data-testid="gee-export-code-preview"
              className="overflow-x-auto rounded-sp-md border border-sp-line bg-sp-surface-muted p-3 font-mono text-xs leading-relaxed text-sp-text"
            >
              <code>{result.artifact?.content ?? ""}</code>
            </pre>
          )}
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-sp-divider px-4 py-3">
          <div className="text-[11px] font-mono text-sp-text-muted truncate">
            {result.artifact?.filename ?? ""}
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {canSendToInspect && (
              <button
                type="button"
                data-testid="gee-export-send-inspect-btn"
                onClick={() => {
                  if (result.artifact && onSendToScriptInspect) {
                    onSendToScriptInspect(result.artifact.content);
                    onClose();
                  }
                }}
                className="inline-flex items-center gap-1.5 rounded-sp-sm border border-sp-accent/40 bg-sp-accent/10 px-3 py-1.5 text-xs font-semibold text-sp-accent hover:bg-sp-accent/20"
              >
                <Play className="h-3.5 w-3.5" />
                {t("geeExport.sendToInspectBtn")}
              </button>
            )}
            <button
              type="button"
              disabled={!result.artifact}
              onClick={handleCopy}
              className="inline-flex items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-1.5 text-xs font-medium text-sp-text hover:bg-sp-surface-muted disabled:opacity-50"
            >
              {copied ? (
                <Check className="h-3.5 w-3.5 text-sp-accent" />
              ) : (
                <Copy className="h-3.5 w-3.5" />
              )}
              {copied
                ? t("geeExport.copiedBtn")
                : t("geeExport.copyBtn")}
            </button>
            <button
              type="button"
              disabled={!result.artifact}
              onClick={handleDownload}
              className="inline-flex items-center gap-1.5 rounded-sp-sm bg-sp-accent px-3 py-1.5 text-xs font-semibold text-white hover:opacity-90 disabled:opacity-50"
            >
              <Download className="h-3.5 w-3.5" />
              {t("geeExport.downloadBtn")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
};
