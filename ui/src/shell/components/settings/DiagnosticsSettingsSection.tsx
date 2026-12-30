import React, { useCallback, useEffect, useState } from "react";
import { Copy, Download, FileText, Loader2, Trash2, Upload, X } from "lucide-react";
import { useI18n } from "@/i18n";
import { ModalOverlay } from "@/components/ui/ModalOverlay";
import { isTauriDesktopHost, probeProviderConnectivity } from "@/lib/bridge";
import {
  clearDiagnosticReports,
  getDiagnosticsState,
  listDiagnosticReports,
  setDiagnosticsEnabled,
  uploadDiagnosticReports,
  type DiagnosticsState,
  type SanitizedDiagnosticRecord,
} from "@/shell/api/diagnostics";

interface ScrubbedConnectivityItem {
  id: string;
  site: string;
  ok: boolean;
  latency_ms: number;
  http_status: number | null;
  error_code: string;
}

interface SupportDiagnosticsBundlePayload {
  schema_version: 1;
  generated_at: string;
  app_version: string;
  os: string;
  arch: string;
  diagnostics_upload_enabled: boolean;
  connectivity_summary: ScrubbedConnectivityItem[];
  recent_errors: SanitizedDiagnosticRecord[];
}

function scrubSupportText(raw: string): string {
  return raw
    .replace(/-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)/gi, "<redacted_private_key>")
    .replace(/(https?|socks5h?):\/\/[^/\s@"'`)\]>]+@/gi, "$1://<redacted>@")
    .replace(
      /"(access_token|refresh_token|session_token|id_token|api_key|apikey|password|passwd|client_secret|private_key|secret|authorization|cookie|token)"\s*:\s*"(?:\\.|[^"\\])*"/gi,
      '"$1":"<redacted>"',
    )
    .replace(/\b(bearer|basic)\s+[A-Za-z0-9._+/=-]+/gi, "$1 <redacted>")
    .replace(
      /\b(api_key|apikey|access_token|refresh_token|session_token|client_secret|private_key|token|password|passwd|secret|cookie|authorization)\s*([=:])\s*("[^"]*"|'[^']*'|[A-Za-z0-9._+/=-]+)/gi,
      "$1$2<redacted>",
    )
    .replace(/\beyJ[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,}\b/g, "<redacted_jwt>")
    .replace(/\bya29\.[A-Za-z0-9._-]{5,}/gi, "<redacted_token>")
    .replace(
      /\b(sk-ant-|sk-|eos_sess_|eos_|github_pat_|ghp_|gho_|hf_|AKIA|AIza|GOCSPX-)[A-Za-z0-9_-]{6,}/gi,
      "<redacted_key>",
    )
    .replace(/(\/Users\/|\/home\/|[A-Za-z]:\\Users\\|[A-Za-z]:\/Users\/)[^/\s\\:"'),;]+/gi, "<HOME>")
    .replace(/(\S)\?[A-Za-z0-9][^ \t\n\r"'<>)\],]*/g, "$1?<redacted>")
    .replace(/[A-Za-z0-9._+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g, "<redacted_email>");
}

function sanitizeRecordForBundle(rec: SanitizedDiagnosticRecord): SanitizedDiagnosticRecord {
  return {
    ...rec,
    source: scrubSupportText(rec.source || "desktop"),
    sanitized_message: scrubSupportText(rec.sanitized_message || ""),
    sanitized_stack: scrubSupportText(rec.sanitized_stack || ""),
  };
}

export function DiagnosticsSettingsSection() {
  const { t, locale } = useI18n();
  const [state, setState] = useState<DiagnosticsState>({
    enabled: false,
    total_count: 0,
    pending_count: 0,
  });
  const [savingSwitch, setSavingSwitch] = useState(false);
  const [uploading, setUploading] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [bundling, setBundling] = useState(false);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);
  const [viewerOpen, setViewerOpen] = useState(false);
  const [records, setRecords] = useState<SanitizedDiagnosticRecord[]>([]);
  const [loadingRecords, setLoadingRecords] = useState(false);

  const refreshState = useCallback(async () => {
    try {
      const next = await getDiagnosticsState();
      setState(next);
    } catch {
      // Keep default safe state when running without desktop runtime
    }
  }, []);

  useEffect(() => {
    void refreshState();
  }, [refreshState]);

  useEffect(() => {
    if (!viewerOpen) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopImmediatePropagation();
        setViewerOpen(false);
      }
    };
    window.addEventListener("keydown", handleKeyDown, true);
    return () => window.removeEventListener("keydown", handleKeyDown, true);
  }, [viewerOpen]);

  const handleToggle = async () => {
    if (savingSwitch) return;
    const prev = state.enabled;
    const nextVal = !prev;
    setState((cur) => ({ ...cur, enabled: nextVal }));
    setSavingSwitch(true);
    setStatusMessage(null);
    try {
      const updated = await setDiagnosticsEnabled(nextVal);
      setState(updated);
      setStatusMessage(nextVal ? t("settings.diagnostics.enabledStatus") : t("settings.diagnostics.disabledStatus"));
    } catch {
      setState((cur) => ({ ...cur, enabled: prev }));
      setStatusMessage(t("settings.diagnostics.saveFailedStatus"));
    } finally {
      setSavingSwitch(false);
    }
  };

  const handleOpenViewer = async () => {
    setViewerOpen(true);
    setLoadingRecords(true);
    try {
      const items = await listDiagnosticReports();
      setRecords(items);
    } catch {
      setRecords([]);
    } finally {
      setLoadingRecords(false);
    }
  };

  const handleUploadNow = async () => {
    if (uploading || state.pending_count === 0) return;
    setUploading(true);
    setStatusMessage(null);
    try {
      const res = await uploadDiagnosticReports();
      const localizedStatus =
        locale === "zh-CN" && res.message_zh
          ? res.message_zh
          : res.attempted === 0
            ? t("settings.diagnostics.uploadNonePendingStatus")
            : res.failed > 0
              ? t("settings.diagnostics.uploadPartialFailedStatus", {
                  uploaded: res.uploaded,
                  failed: res.failed,
                })
              : t("settings.diagnostics.uploadCompleteStatus", {
                  uploaded: res.uploaded,
                  attempted: res.attempted,
                });
      setStatusMessage(localizedStatus);
      await refreshState();
      if (viewerOpen) {
        setRecords(await listDiagnosticReports());
      }
    } catch {
      setStatusMessage(t("settings.diagnostics.uploadFailedStatus"));
    } finally {
      setUploading(false);
    }
  };

  const handleClear = async () => {
    if (clearing || state.total_count === 0) return;
    setClearing(true);
    setStatusMessage(null);
    try {
      const next = await clearDiagnosticReports();
      setState(next);
      setRecords([]);
      setStatusMessage(t("settings.diagnostics.clearedStatus"));
    } catch {
      setStatusMessage(t("settings.diagnostics.clearFailedStatus"));
    } finally {
      setClearing(false);
    }
  };

  const assembleSupportBundleJson = useCallback(async (): Promise<string> => {
    // Authoritative desktop SSOT: invoke Rust `shell_diagnostics_export_bundle`
    // so app_version, os, arch, active_network_mode, and scrubbed diagnostics come
    // directly from the backend even when 0 local error records exist.
    if (isTauriDesktopHost() && typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) {
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        const bundleJson = await invoke<string>("shell_diagnostics_export_bundle");
        if (typeof bundleJson === "string" && bundleJson.trim().startsWith("{")) {
          return bundleJson;
        }
      } catch {
        // Fall back to safe client-side assembly when native IPC is unavailable
      }
    }

    const [rawRecords, probeOutcome] = await Promise.all([
      listDiagnosticReports().catch(() => [] as SanitizedDiagnosticRecord[]),
      probeProviderConnectivity().catch(() => null),
    ]);
    const recentErrors = rawRecords.slice(0, 50).map(sanitizeRecordForBundle);
    const connectivitySummary: ScrubbedConnectivityItem[] =
      probeOutcome && "ok" in probeOutcome && probeOutcome.ok && Array.isArray(probeOutcome.results)
        ? probeOutcome.results.map((item) => ({
            id: scrubSupportText(String(item.id ?? "")),
            site: scrubSupportText(String(item.site ?? "")),
            ok: Boolean(item.ok),
            latency_ms: Number.isFinite(item.latency_ms) ? item.latency_ms : 0,
            http_status: item.http_status ?? null,
            error_code: scrubSupportText(String(item.error_code ?? "")),
          }))
        : [];
    const firstRec = recentErrors[0];
    const platformText =
      typeof navigator !== "undefined" && typeof navigator.platform === "string"
        ? navigator.platform
        : "unknown";
    const payload: SupportDiagnosticsBundlePayload = {
      schema_version: 1,
      generated_at: new Date().toISOString(),
      app_version: firstRec?.app_version || "desktop",
      os: firstRec?.os || scrubSupportText(platformText),
      arch: firstRec?.arch || "unknown",
      diagnostics_upload_enabled: state.enabled,
      connectivity_summary: connectivitySummary,
      recent_errors: recentErrors,
    };
    return JSON.stringify(payload, null, 2);
  }, [state.enabled]);

  const handleCopyBundle = async () => {
    if (bundling) return;
    setBundling(true);
    setStatusMessage(null);
    try {
      const jsonText = await assembleSupportBundleJson();
      if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(jsonText);
        setStatusMessage(t("settings.diagnostics.copyBundleSuccess"));
      } else {
        setStatusMessage(t("settings.diagnostics.copyBundleFailed"));
      }
    } catch {
      setStatusMessage(t("settings.diagnostics.copyBundleFailed"));
    } finally {
      setBundling(false);
    }
  };

  const handleExportBundle = async () => {
    if (bundling) return;
    setBundling(true);
    setStatusMessage(null);
    try {
      const jsonText = await assembleSupportBundleJson();
      const stamp = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
      const blob = new Blob([jsonText], { type: "application/json;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `eostage-diagnostics-bundle-${stamp}.json`;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      URL.revokeObjectURL(url);
      setStatusMessage(t("settings.diagnostics.exportBundleSuccess"));
    } catch {
      setStatusMessage(t("settings.diagnostics.exportBundleFailed"));
    } finally {
      setBundling(false);
    }
  };

  return (
    <div className="eo-settings-section" data-testid="diagnostics-settings-section">
      <h3 className="text-[13px] font-semibold text-sp-text-secondary">{t("settings.diagnostics.title")}</h3>

      <div className="eo-settings-card">
        <div className="eo-settings-card-content divide-y divide-sp-divider">
          <div className="eo-settings-card-row">
            <div className="flex items-center justify-between gap-4">
              <div className="flex min-w-0 flex-1 flex-col gap-1">
                <h4 className="text-[14px] font-normal text-sp-text">{t("settings.diagnostics.switchTitle")}</h4>
                <div className="text-[12.5px] text-sp-text-secondary">
                  {t("settings.diagnostics.switchDescription")}
                </div>
              </div>
              <button
                type="button"
                role="switch"
                data-testid="diagnostics-upload-switch"
                aria-checked={state.enabled}
                aria-label={t("settings.diagnostics.switchTitle")}
                disabled={savingSwitch}
                onClick={() => void handleToggle()}
                className="eo-settings-switch shrink-0 cursor-pointer disabled:opacity-50"
              >
                <span className="eo-settings-switch-thumb" />
              </button>
            </div>
          </div>

          <div className="eo-settings-card-row">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="text-[12.5px] text-sp-text-secondary font-mono tabular-nums" data-testid="diagnostics-local-count">
                {t("settings.diagnostics.localCount", { total: state.total_count, pending: state.pending_count })}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  data-testid="diagnostics-view-records-btn"
                  onClick={() => void handleOpenViewer()}
                  className="eo-settings-btn-secondary"
                >
                  <FileText className="h-3.5 w-3.5" />
                  <span>{t("settings.diagnostics.viewRecords")}</span>
                </button>
                <button
                  type="button"
                  data-testid="diagnostics-copy-bundle-btn"
                  disabled={bundling}
                  onClick={() => void handleCopyBundle()}
                  className="eo-settings-btn-secondary disabled:opacity-45"
                >
                  {bundling ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Copy className="h-3.5 w-3.5" />}
                  <span>{t("settings.diagnostics.copyBundle")}</span>
                </button>
                <button
                  type="button"
                  data-testid="diagnostics-export-bundle-btn"
                  disabled={bundling}
                  onClick={() => void handleExportBundle()}
                  className="eo-settings-btn-secondary disabled:opacity-45"
                >
                  <Download className="h-3.5 w-3.5" />
                  <span>{t("settings.diagnostics.exportBundle")}</span>
                </button>
                <button
                  type="button"
                  data-testid="diagnostics-upload-now-btn"
                  disabled={uploading || state.pending_count === 0}
                  onClick={() => void handleUploadNow()}
                  className="eo-settings-btn-secondary disabled:opacity-45"
                >
                  {uploading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Upload className="h-3.5 w-3.5" />}
                  <span>{t("settings.diagnostics.uploadNow")}</span>
                </button>
                <button
                  type="button"
                  data-testid="diagnostics-clear-btn"
                  disabled={clearing || state.total_count === 0}
                  onClick={() => void handleClear()}
                  className="eo-settings-btn-secondary disabled:opacity-45"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  <span>{t("settings.diagnostics.clearRecords")}</span>
                </button>
              </div>
            </div>
            {statusMessage && (
              <p className="mt-2 text-xs text-sp-text-secondary" role="status" data-testid="diagnostics-status-msg">
                {statusMessage}
              </p>
            )}
          </div>
        </div>
      </div>

      {viewerOpen && (
        <ModalOverlay
          onClose={() => setViewerOpen(false)}
          role="dialog"
          aria-modal={true}
          aria-label={t("settings.diagnostics.viewerTitle")}
          data-testid="diagnostics-viewer-modal"
          className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-black/35"
        >
          <div
            className="flex max-h-[80vh] w-full max-w-2xl flex-col rounded-card border border-sp-line bg-sp-card shadow-modal overflow-hidden"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between border-b border-sp-divider px-5 py-3.5">
              <div>
                <h3 className="text-[14px] font-semibold text-sp-text">{t("settings.diagnostics.viewerTitle")}</h3>
                <p className="text-xs text-sp-text-muted">{t("settings.diagnostics.viewerSubtitle")}</p>
              </div>
              <button
                type="button"
                aria-label={t("settings.diagnostics.viewerClose")}
                onClick={() => setViewerOpen(false)}
                className="flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="flex-1 overflow-y-auto p-5 space-y-3">
              {loadingRecords ? (
                <div className="py-8 text-center text-xs text-sp-text-muted">{t("settings.diagnostics.viewerLoading")}</div>
              ) : records.length === 0 ? (
                <div className="py-8 text-center text-xs text-sp-text-muted">{t("settings.diagnostics.viewerEmpty")}</div>
              ) : (
                records.map((rec) => (
                  <div
                    key={rec.report_id}
                    className="rounded-sp-md border border-sp-line bg-sp-surface p-3 space-y-1.5"
                  >
                    <div className="flex items-center justify-between gap-2 text-xs">
                      <span className="font-mono font-semibold text-sp-text">
                        [{rec.category}] {rec.error_code}
                      </span>
                      <span className="font-mono text-sp-text-muted">
                        {rec.uploaded ? t("settings.diagnostics.uploadedBadge") : t("settings.diagnostics.pendingBadge")} · {rec.created_at}
                      </span>
                    </div>
                    <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-all rounded-sp-sm bg-sp-canvas p-2 text-xs font-mono text-sp-text-secondary">
                      {JSON.stringify(rec, null, 2)}
                    </pre>
                  </div>
                ))
              )}
            </div>
          </div>
        </ModalOverlay>
      )}
    </div>
  );
}
