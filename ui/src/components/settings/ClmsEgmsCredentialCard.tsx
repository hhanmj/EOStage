import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertCircle,
  ExternalLink,
  KeyRound,
  Loader2,
  Save,
  ShieldCheck,
  Trash2,
  Upload,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Popconfirm } from "@/components/ui/Popconfirm";
import { Textarea } from "@/components/ui/textarea";
import { openExternalUrl } from "@/lib/bridge";
import {
  CLMS_TOKEN_DOCS_URL,
  egmsCredentialClear,
  egmsCredentialSave,
  egmsCredentialStatus,
  formatEgmsIpcError,
  type EgmsCredentialState,
  type EgmsCredentialStatusResponse,
} from "@/lib/egmsBridge";

export interface ClmsEgmsCredentialCardProps {
  className?: string;
  onStatusChange?: (status: EgmsCredentialStatusResponse) => void;
}

/**
 * Presence-only Settings card for Copernicus CLMS API 2.0 `token.jwt` service keys.
 * Raw credential JSON lives strictly in a transient input buffer and is cleared
 * immediately after every save/import attempt; private key text is never echoed.
 */
export function ClmsEgmsCredentialCard({
  className,
  onStatusChange,
}: ClmsEgmsCredentialCardProps) {
  const { t } = useI18n();
  const [status, setStatus] = useState<EgmsCredentialState | "loading">("loading");
  const [draftJson, setDraftJson] = useState("");
  const [saving, setSaving] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [clearConfirmOpen, setClearConfirmOpen] = useState(false);
  const [feedback, setFeedback] = useState<{ tone: "success" | "error"; message: string } | null>(
    null,
  );

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const clearBtnRef = useRef<HTMLButtonElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const mountedRef = useRef(true);
  const onStatusChangeRef = useRef(onStatusChange);
  onStatusChangeRef.current = onStatusChange;

  const applyStatusResponse = useCallback((res: EgmsCredentialStatusResponse) => {
    setStatus(res.status);
    onStatusChangeRef.current?.(res);
  }, []);

  const clearTransientDraft = useCallback(() => {
    setDraftJson("");
    if (textareaRef.current) {
      textareaRef.current.value = "";
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    void (async () => {
      try {
        const res = await egmsCredentialStatus();
        if (!mountedRef.current) return;
        applyStatusResponse(res);
      } catch {
        if (!mountedRef.current) return;
        setStatus("unavailable");
        setFeedback({ tone: "error", message: t("settings.egms.errorStatus") });
      }
    })();
    return () => {
      mountedRef.current = false;
      setDraftJson("");
    };
  }, [applyStatusResponse, t]);

  const submitRawJson = useCallback(
    async (raw: string) => {
      if (saving || clearing) return;
      if (!raw.trim()) {
        clearTransientDraft();
        setFeedback({ tone: "error", message: t("settings.egms.errorEmpty") });
        return;
      }
      setSaving(true);
      setFeedback(null);
      try {
        const res = await egmsCredentialSave(raw);
        if (!mountedRef.current) return;
        applyStatusResponse(res);
        setFeedback({ tone: "success", message: t("settings.egms.savedNotice") });
      } catch (err) {
        if (!mountedRef.current) return;
        const safeCode = formatEgmsIpcError(err, t("settings.egms.errorInvalid"));
        setFeedback({
          tone: "error",
          message:
            safeCode === "EGMS_CREDENTIAL_UNAVAILABLE"
              ? t("settings.egms.errorStatus")
              : t("settings.egms.errorInvalid"),
        });
      } finally {
        clearTransientDraft();
        if (mountedRef.current) {
          setSaving(false);
        }
      }
    },
    [applyStatusResponse, clearTransientDraft, clearing, saving, t],
  );

  const handleFileChange = useCallback(
    async (event: React.ChangeEvent<HTMLInputElement>) => {
      const file = event.target.files?.[0];
      event.target.value = "";
      if (!file) return;
      try {
        const text = await file.text();
        await submitRawJson(text);
      } catch {
        clearTransientDraft();
        if (mountedRef.current) {
          setFeedback({ tone: "error", message: t("settings.egms.errorFileRead") });
        }
      }
    },
    [clearTransientDraft, submitRawJson, t],
  );

  const handleClearConfirmed = useCallback(async () => {
    setClearConfirmOpen(false);
    if (clearing || saving) return;
    setClearing(true);
    setFeedback(null);
    try {
      const res = await egmsCredentialClear();
      if (!mountedRef.current) return;
      applyStatusResponse(res);
      setFeedback({ tone: "success", message: t("settings.egms.clearedNotice") });
    } catch {
      if (!mountedRef.current) return;
      setFeedback({ tone: "error", message: t("settings.egms.errorClear") });
    } finally {
      clearTransientDraft();
      if (mountedRef.current) {
        setClearing(false);
      }
    }
  }, [applyStatusResponse, clearTransientDraft, clearing, saving, t]);

  const handleOpenPortal = useCallback(
    async (event: React.MouseEvent<HTMLAnchorElement>) => {
      event.preventDefault();
      try {
        const res = await openExternalUrl(CLMS_TOKEN_DOCS_URL);
        if (!res.ok && mountedRef.current) {
          setFeedback({ tone: "error", message: t("settings.egms.errorExternalOpen") });
        }
      } catch {
        if (mountedRef.current) {
          setFeedback({ tone: "error", message: t("settings.egms.errorExternalOpen") });
        }
      }
    },
    [t],
  );

  const badgeVariant =
    status === "set" ? "success" : status === "unavailable" ? "warning" : "neutral";
  const badgeLabel =
    status === "loading"
      ? t("settings.egms.statusLoading")
      : status === "set"
        ? t("settings.egms.statusReady")
        : status === "unavailable"
          ? t("settings.egms.statusUnavailable")
          : t("settings.egms.statusNotConfigured");

  const busy = saving || clearing || status === "loading";

  return (
    <section
      data-testid="clms-egms-credential-card"
      data-egms-credential-status={status}
      className={cn(
        "min-w-0 rounded-xl border border-sp-line bg-sp-surface p-4 text-sp-text",
        className,
      )}
    >
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="flex min-w-0 items-start gap-2.5">
          <div className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-primary/10 text-primary">
            <KeyRound className="h-4 w-4" aria-hidden="true" />
          </div>
          <div className="min-w-0">
            <h3 className="text-sm font-semibold text-sp-text">{t("settings.egms.title")}</h3>
            <p className="mt-0.5 text-xs text-sp-text-muted">{t("settings.egms.subtitle")}</p>
          </div>
        </div>
        <Badge variant={badgeVariant} data-testid="clms-egms-status-badge">
          {status === "loading" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
          {status === "set" && <ShieldCheck className="h-3 w-3" aria-hidden="true" />}
          {status === "unavailable" && <AlertCircle className="h-3 w-3" aria-hidden="true" />}
          <span>{badgeLabel}</span>
        </Badge>
      </div>

      <div className="mt-3 space-y-2.5">
        <label
          htmlFor="clms-egms-token-input"
          className="block text-xs font-medium text-sp-text-secondary"
        >
          {t("settings.egms.inputLabel")}
        </label>
        <Textarea
          ref={textareaRef}
          id="clms-egms-token-input"
          data-testid="clms-egms-token-input"
          value={draftJson}
          onChange={(e) => {
            setDraftJson(e.target.value);
            if (feedback) setFeedback(null);
          }}
          placeholder={t("settings.egms.inputPlaceholder")}
          spellCheck={false}
          autoComplete="off"
          disabled={busy}
          rows={4}
          className="font-mono text-xs"
        />
        <p className="flex items-start gap-1.5 text-xs text-sp-text-muted">
          <ShieldCheck className="mt-0.5 h-3.5 w-3.5 shrink-0 text-success" aria-hidden="true" />
          <span>{t("settings.egms.securityNote")}</span>
        </p>
      </div>

      <input
        ref={fileInputRef}
        type="file"
        accept=".jwt,.json,application/json"
        data-testid="clms-egms-file-input"
        className="sr-only"
        onChange={(e) => void handleFileChange(e)}
      />

      <div className="mt-3 flex flex-wrap items-center gap-2">
        <Button
          type="button"
          size="sm"
          data-testid="clms-egms-save-btn"
          loading={saving}
          loadingLabel={t("settings.egms.savingBtn")}
          disabled={busy || !draftJson.trim()}
          onClick={() => void submitRawJson(draftJson)}
        >
          <Save className="h-3.5 w-3.5" aria-hidden="true" />
          <span>{t("settings.egms.saveBtn")}</span>
        </Button>

        <Button
          type="button"
          size="sm"
          variant="outline"
          data-testid="clms-egms-import-btn"
          disabled={busy}
          onClick={() => fileInputRef.current?.click()}
        >
          <Upload className="h-3.5 w-3.5" aria-hidden="true" />
          <span>{t("settings.egms.importFileBtn")}</span>
        </Button>

        <Button
          ref={clearBtnRef}
          type="button"
          size="sm"
          variant="outline"
          data-testid="clms-egms-clear-btn"
          loading={clearing}
          loadingLabel={t("settings.egms.clearingBtn")}
          disabled={busy || status !== "set"}
          onClick={() => setClearConfirmOpen(true)}
        >
          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
          <span>{t("settings.egms.clearBtn")}</span>
        </Button>

        <a
          href={CLMS_TOKEN_DOCS_URL}
          target="_blank"
          rel="noopener noreferrer"
          data-testid="clms-egms-portal-link"
          onClick={(e) => void handleOpenPortal(e)}
          className="ml-auto inline-flex items-center gap-1 text-xs font-medium text-primary hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <ExternalLink className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span>{t("settings.egms.portalLinkLabel")}</span>
        </a>
      </div>

      <Popconfirm
        open={clearConfirmOpen}
        anchorEl={clearBtnRef.current}
        title={t("settings.egms.clearConfirmTitle")}
        description={t("settings.egms.clearConfirmDesc")}
        confirmLabel={t("settings.egms.clearConfirmBtn")}
        cancelLabel={t("settings.egms.cancelBtn")}
        tone="danger"
        busy={clearing}
        testId="clms-egms-clear-confirm"
        onConfirm={() => void handleClearConfirmed()}
        onCancel={() => setClearConfirmOpen(false)}
      />

      {feedback && (
        <p
          role={feedback.tone === "error" ? "alert" : "status"}
          data-testid="clms-egms-feedback"
          className={cn(
            "mt-2.5 flex items-center gap-1.5 text-xs",
            feedback.tone === "error" ? "text-destructive" : "text-success",
          )}
        >
          {feedback.tone === "error" ? (
            <AlertCircle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          ) : (
            <ShieldCheck className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          )}
          <span>{feedback.message}</span>
        </p>
      )}
    </section>
  );
}
