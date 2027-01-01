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
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Popconfirm } from "@/components/ui/Popconfirm";
import { Textarea } from "@/components/ui/textarea";
import { openExternalUrl } from "@/lib/bridge";
import {
  CLMS_TOKEN_DOCS_URL,
  MAX_CLMS_SERVICE_KEY_BYTES,
  egmsCredentialClear,
  egmsCredentialSave,
  egmsCredentialStatus,
  extractEgmsErrorCode,
  validateClmsServiceKeyJson,
  type EgmsCredentialState,
  type EgmsCredentialStatusResponse,
} from "@/lib/egmsBridge";

export interface ClmsEgmsCredentialCardProps {
  id?: string;
  className?: string;
  onStatusChange?: (status: EgmsCredentialStatusResponse) => void;
}

const KNOWN_SETTINGS_ERROR_CODES = new Set([
  "EGMS_CREDENTIAL_EMPTY",
  "EGMS_CREDENTIAL_TOO_LARGE",
  "EGMS_CREDENTIAL_INVALID",
  "EGMS_CREDENTIAL_UNAVAILABLE",
  "CREDENTIAL_STORE_UNAVAILABLE",
  "DL004",
]);

/**
 * Presence-only Settings card for Copernicus CLMS API 2.0 `token.jwt` service keys.
 *
 * Security invariants:
 * - Enforces `MAX_CLMS_SERVICE_KEY_BYTES` (131,072 bytes) on `file.size` BEFORE
 *   calling `file.text()`, and on UTF-8 byte length of pasted text BEFORE IPC.
 * - Validates required JSON fields client-side before IPC.
 * - Clears the raw textarea buffer immediately on dispatch (not only in finally).
 * - Guards async status loads, deferred file imports, saves, and clears with a
 *   monotonic generation counter + lock so stale operations never write after
 *   Clear or unmount.
 * - Never echoes private key text in DOM, alerts, titles, or aria attributes.
 */
export function ClmsEgmsCredentialCard({
  id = "clms-egms-settings-card",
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
  const generationRef = useRef(0);
  const operationLockRef = useRef(false);
  const onStatusChangeRef = useRef(onStatusChange);
  onStatusChangeRef.current = onStatusChange;

  const resolveErrorMessage = useCallback(
    (err: unknown): string => {
      const code = extractEgmsErrorCode(err);
      if (code && KNOWN_SETTINGS_ERROR_CODES.has(code)) {
        return t(`settings.egms.errors.${code}` as MessageKey);
      }
      return t("settings.egms.errorInvalid");
    },
    [t],
  );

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
    const gen = ++generationRef.current;
    void (async () => {
      try {
        const res = await egmsCredentialStatus();
        if (!mountedRef.current || gen !== generationRef.current) return;
        applyStatusResponse(res);
      } catch {
        if (!mountedRef.current || gen !== generationRef.current) return;
        setStatus("unavailable");
        setFeedback({ tone: "error", message: t("settings.egms.errorStatus") });
      }
    })();
    return () => {
      mountedRef.current = false;
      generationRef.current += 1;
      operationLockRef.current = false;
      setDraftJson("");
    };
  }, [applyStatusResponse, t]);

  const executeValidatedSave = useCallback(
    async (raw: string, gen: number) => {
      const validation = validateClmsServiceKeyJson(raw);
      if (!validation.ok) {
        clearTransientDraft();
        if (mountedRef.current && gen === generationRef.current) {
          setFeedback({
            tone: "error",
            message:
              validation.code === "EGMS_CREDENTIAL_TOO_LARGE"
                ? t("settings.egms.errorTooLarge")
                : validation.code === "EGMS_CREDENTIAL_EMPTY"
                  ? t("settings.egms.errorEmpty")
                  : t("settings.egms.errorInvalid"),
          });
        }
        return;
      }

      // Clear raw textarea buffer immediately on dispatch, before awaiting IPC.
      clearTransientDraft();
      setSaving(true);
      setFeedback(null);
      try {
        const res = await egmsCredentialSave(raw);
        if (!mountedRef.current || gen !== generationRef.current) return;
        applyStatusResponse(res);
        if (res.status === "set") {
          setFeedback({ tone: "success", message: t("settings.egms.savedNotice") });
        } else {
          setFeedback({
            tone: "error",
            message: t("settings.egms.errorStatusUnavailableAfterSave"),
          });
        }
      } catch (err) {
        if (!mountedRef.current || gen !== generationRef.current) return;
        setFeedback({ tone: "error", message: resolveErrorMessage(err) });
      } finally {
        clearTransientDraft();
        if (mountedRef.current && gen === generationRef.current) {
          setSaving(false);
        }
      }
    },
    [applyStatusResponse, clearTransientDraft, resolveErrorMessage, t],
  );

  const submitRawJson = useCallback(
    async (raw: string) => {
      if (operationLockRef.current || saving || clearing) return;
      operationLockRef.current = true;
      const gen = ++generationRef.current;
      try {
        await executeValidatedSave(raw, gen);
      } finally {
        if (gen === generationRef.current) {
          operationLockRef.current = false;
        }
      }
    },
    [clearing, executeValidatedSave, saving],
  );

  const handleFileChange = useCallback(
    async (event: React.ChangeEvent<HTMLInputElement>) => {
      const file = event.target.files?.[0];
      event.target.value = "";
      if (!file) return;
      if (operationLockRef.current || saving || clearing) return;

      // Enforce byte cap on file.size strictly BEFORE calling file.text().
      if (file.size > MAX_CLMS_SERVICE_KEY_BYTES) {
        clearTransientDraft();
        setFeedback({ tone: "error", message: t("settings.egms.errorTooLarge") });
        return;
      }

      // Acquire lock & advance generation BEFORE awaiting file.text().
      operationLockRef.current = true;
      const gen = ++generationRef.current;
      clearTransientDraft();
      setFeedback(null);
      try {
        const text = await file.text();
        if (!mountedRef.current || gen !== generationRef.current) return;
        await executeValidatedSave(text, gen);
      } catch {
        clearTransientDraft();
        if (mountedRef.current && gen === generationRef.current) {
          setFeedback({ tone: "error", message: t("settings.egms.errorFileRead") });
        }
      } finally {
        if (gen === generationRef.current) {
          operationLockRef.current = false;
        }
      }
    },
    [clearTransientDraft, clearing, executeValidatedSave, saving, t],
  );

  const handleClearConfirmed = useCallback(async () => {
    setClearConfirmOpen(false);
    // Serialize against an in-flight Save IPC mutation.
    if (saving || clearing) return;
    // Advance generation unconditionally so any pending deferred file.text() is invalidated.
    const gen = ++generationRef.current;
    operationLockRef.current = true;
    clearTransientDraft();
    setSaving(false);
    setClearing(true);
    setFeedback(null);
    try {
      const res = await egmsCredentialClear();
      if (!mountedRef.current || gen !== generationRef.current) return;
      applyStatusResponse(res);
      if (res.status === "none") {
        setFeedback({ tone: "success", message: t("settings.egms.clearedNotice") });
      } else {
        setFeedback({ tone: "error", message: t("settings.egms.errorClear") });
      }
    } catch {
      if (!mountedRef.current || gen !== generationRef.current) return;
      setFeedback({ tone: "error", message: t("settings.egms.errorClear") });
    } finally {
      clearTransientDraft();
      if (gen === generationRef.current) {
        operationLockRef.current = false;
        if (mountedRef.current) {
          setClearing(false);
        }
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

  const badgeClass =
    status === "set"
      ? "border-transparent bg-sp-success-bg text-sp-success-text"
      : status === "unavailable"
        ? "border-transparent bg-sp-warning-bg text-sp-warning-text"
        : "";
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
      id={id}
      data-testid="clms-egms-credential-card"
      data-egms-credential-status={status}
      className={cn(
        "min-w-0 rounded-xl border border-sp-line bg-sp-surface p-4 text-sp-text",
        className,
      )}
    >
      <div className="flex items-start justify-between gap-4">
        <div className="flex min-w-0 flex-1 items-start gap-2.5">
          <div className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-primary/10 text-primary">
            <KeyRound className="h-4 w-4" aria-hidden="true" />
          </div>
          <div className="min-w-0 flex-1">
            <h3 className="text-sm font-semibold text-sp-text">{t("settings.egms.title")}</h3>
            <p className="mt-0.5 text-xs text-sp-text-muted">{t("settings.egms.subtitle")}</p>
          </div>
        </div>
        <Badge
          variant="neutral"
          data-testid="clms-egms-status-badge"
          className={cn("shrink-0 whitespace-nowrap", badgeClass)}
        >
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
          <ShieldCheck
            className="mt-0.5 h-3.5 w-3.5 shrink-0 text-sp-success-text"
            aria-hidden="true"
          />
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
          className="ml-auto inline-flex items-center gap-1 text-xs font-medium text-sp-text underline decoration-sp-text-muted underline-offset-2 hover:text-sp-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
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
            "mt-2.5 flex items-center gap-1.5 rounded-md px-2.5 py-1.5 text-xs",
            feedback.tone === "error"
              ? "bg-sp-danger-bg text-sp-danger-text"
              : "bg-sp-success-bg text-sp-success-text",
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
