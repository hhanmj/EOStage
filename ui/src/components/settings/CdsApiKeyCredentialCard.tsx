import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertCircle,
  ExternalLink,
  KeyRound,
  Loader2,
  Save,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Popconfirm } from "@/components/ui/Popconfirm";
import { openExternalUrl } from "@/lib/bridge";
import {
  CDS_PORTAL_URL,
  WEATHER_CREDENTIALS_CHANGED_EVENT,
  credentialClearCdsKey,
  credentialReadCdsStatus,
  credentialSaveCdsKey,
  extractWeatherErrorCode,
  isCdsSourceConfigured,
  normalizeCdsCredentialSource,
  validateCdsApiKey,
  type CdsCredentialSource,
} from "@/shell/api/weather";

export interface CdsApiKeyCredentialCardProps {
  id?: string;
  className?: string;
  onStatusChange?: (source: CdsCredentialSource) => void;
}

const KNOWN_CDS_ERROR_CODES = new Set([
  "CDS_CREDENTIAL_EMPTY",
  "CDS_CREDENTIAL_TOO_LARGE",
  "CDS_CREDENTIAL_CONTROL_CHAR",
  "CDS_CREDENTIAL_WHITESPACE",
  "CREDENTIAL_STORE_UNAVAILABLE",
  "DL004",
]);

/**
 * Presence-only Settings card for optional Copernicus CDS API v2 keys.
 *
 * Security invariants:
 * - Enforces raw UTF-16 / byte cap and rejects control chars (\r, \n, \0, \t)
 *   strictly BEFORE trimming and BEFORE crossing Tauri IPC.
 * - Clears raw password input buffer immediately on dispatch.
 * - Serializes Save and Clear mutations with a lock + monotonic generation counter.
 * - Verifies returned `status.cds` before rendering any success notice.
 * - Quietly reports `"none"` outside Tauri so jsdom tests never emit unsolicited alerts.
 */
export function CdsApiKeyCredentialCard({
  id = "cds-api-settings-card",
  className,
  onStatusChange,
}: CdsApiKeyCredentialCardProps) {
  const { t } = useI18n();
  const [source, setSource] = useState<CdsCredentialSource | "loading">("loading");
  const [draftKey, setDraftKey] = useState("");
  const [saving, setSaving] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [clearConfirmOpen, setClearConfirmOpen] = useState(false);
  const [feedback, setFeedback] = useState<{ tone: "success" | "error"; message: string } | null>(
    null,
  );

  const inputRef = useRef<HTMLInputElement | null>(null);
  const clearBtnRef = useRef<HTMLButtonElement | null>(null);
  const mountedRef = useRef(true);
  const generationRef = useRef(0);
  const operationLockRef = useRef(false);
  const onStatusChangeRef = useRef(onStatusChange);
  onStatusChangeRef.current = onStatusChange;
  const tRef = useRef(t);
  tRef.current = t;

  const resolveErrorMessage = useCallback(
    (err: unknown): string => {
      const code = extractWeatherErrorCode(err);
      if (code && KNOWN_CDS_ERROR_CODES.has(code)) {
        return t(`settings.cds.errors.${code}` as MessageKey);
      }
      return t("settings.cds.errorInvalid");
    },
    [t],
  );

  const applySource = useCallback((next: CdsCredentialSource) => {
    setSource(next);
    onStatusChangeRef.current?.(next);
  }, []);

  const clearTransientDraft = useCallback(() => {
    setDraftKey("");
    if (inputRef.current) {
      inputRef.current.value = "";
    }
  }, []);

  // Mount-only lifecycle effect decoupled from `t` so locale switches never invalidate in-flight mutations.
  useEffect(() => {
    mountedRef.current = true;
    const gen = ++generationRef.current;
    void (async () => {
      try {
        const nextSource = await credentialReadCdsStatus();
        if (!mountedRef.current || gen !== generationRef.current) return;
        applySource(nextSource);
      } catch {
        if (!mountedRef.current || gen !== generationRef.current) return;
        setSource("unavailable");
        setFeedback({ tone: "error", message: tRef.current("settings.cds.errorStatus") });
      }
    })();
    return () => {
      mountedRef.current = false;
      generationRef.current += 1;
      operationLockRef.current = false;
      setDraftKey("");
    };
  }, [applySource]);

  // Refresh presence-only status when another view modifies CDS credentials.
  useEffect(() => {
    if (typeof window === "undefined") return;
    const onChanged = (event: Event) => {
      const accountId = (event as CustomEvent<{ accountId?: string } | undefined>)?.detail
        ?.accountId;
      if (accountId && accountId !== "cds") return;
      if (operationLockRef.current) return;
      const gen = ++generationRef.current;
      void (async () => {
        try {
          const nextSource = await credentialReadCdsStatus();
          if (!mountedRef.current || gen !== generationRef.current) return;
          applySource(nextSource);
        } catch {
          if (!mountedRef.current || gen !== generationRef.current) return;
          setSource("unavailable");
        }
      })();
    };
    window.addEventListener(WEATHER_CREDENTIALS_CHANGED_EVENT, onChanged);
    return () => {
      window.removeEventListener(WEATHER_CREDENTIALS_CHANGED_EVENT, onChanged);
    };
  }, [applySource]);

  const handleSave = useCallback(async () => {
    if (operationLockRef.current || saving || clearing) return;
    const raw = draftKey;
    const validation = validateCdsApiKey(raw);
    if (!validation.ok) {
      clearTransientDraft();
      setFeedback({
        tone: "error",
        message: t(`settings.cds.errors.${validation.code}` as MessageKey),
      });
      return;
    }

    operationLockRef.current = true;
    const gen = ++generationRef.current;
    // Clear raw input buffer immediately on dispatch, before awaiting IPC.
    clearTransientDraft();
    setSaving(true);
    setFeedback(null);
    try {
      const res = await credentialSaveCdsKey(raw);
      if (!mountedRef.current || gen !== generationRef.current) return;
      const confirmedSource = normalizeCdsCredentialSource(res.status?.cds);
      applySource(confirmedSource);
      if (confirmedSource === "keychain") {
        setFeedback({ tone: "success", message: t("settings.cds.savedNotice") });
      } else if (confirmedSource === "env" || confirmedSource === "rc_file") {
        setFeedback({
          tone: "error",
          message: t("settings.cds.errorKeychainNotConfirmedAfterSave"),
        });
      } else {
        setFeedback({
          tone: "error",
          message: t("settings.cds.errorStatusUnavailableAfterSave"),
        });
      }
    } catch (err) {
      if (!mountedRef.current || gen !== generationRef.current) return;
      setFeedback({ tone: "error", message: resolveErrorMessage(err) });
    } finally {
      clearTransientDraft();
      if (gen === generationRef.current) {
        operationLockRef.current = false;
        if (mountedRef.current) {
          setSaving(false);
        }
      }
    }
  }, [applySource, clearTransientDraft, clearing, draftKey, resolveErrorMessage, saving, t]);

  const handleClearConfirmed = useCallback(async () => {
    setClearConfirmOpen(false);
    if (operationLockRef.current || saving || clearing) return;
    operationLockRef.current = true;
    const gen = ++generationRef.current;
    clearTransientDraft();
    setClearing(true);
    setFeedback(null);
    try {
      const res = await credentialClearCdsKey();
      if (!mountedRef.current || gen !== generationRef.current) return;
      const confirmedSource = normalizeCdsCredentialSource(res.status?.cds);
      applySource(confirmedSource);
      if (confirmedSource === "none") {
        setFeedback({ tone: "success", message: t("settings.cds.clearedNotice") });
      } else if (isCdsSourceConfigured(confirmedSource)) {
        setFeedback({
          tone: "error",
          message: t("settings.cds.errorStillConfiguredAfterClear"),
        });
      } else {
        setFeedback({ tone: "error", message: t("settings.cds.errorClear") });
      }
    } catch (err) {
      if (!mountedRef.current || gen !== generationRef.current) return;
      setFeedback({ tone: "error", message: resolveErrorMessage(err) });
    } finally {
      clearTransientDraft();
      if (gen === generationRef.current) {
        operationLockRef.current = false;
        if (mountedRef.current) {
          setClearing(false);
        }
      }
    }
  }, [applySource, clearTransientDraft, clearing, resolveErrorMessage, saving, t]);

  const handleOpenPortal = useCallback(
    async (event: React.MouseEvent<HTMLAnchorElement>) => {
      event.preventDefault();
      try {
        const res = await openExternalUrl(CDS_PORTAL_URL);
        if (!res.ok && mountedRef.current) {
          setFeedback({ tone: "error", message: t("settings.cds.errorExternalOpen") });
        }
      } catch {
        if (mountedRef.current) {
          setFeedback({ tone: "error", message: t("settings.cds.errorExternalOpen") });
        }
      }
    },
    [t],
  );

  const isConfigured = source !== "loading" && isCdsSourceConfigured(source);
  const badgeClass = isConfigured
    ? "border-transparent bg-sp-success-bg text-sp-success-text"
    : source === "unavailable"
      ? "border-transparent bg-sp-warning-bg text-sp-warning-text"
      : "";

  const badgeLabel =
    source === "loading"
      ? t("settings.cds.statusLoading")
      : source === "keychain"
        ? t("settings.cds.statusKeychain")
        : source === "env"
          ? t("settings.cds.statusEnv")
          : source === "rc_file"
            ? t("settings.cds.statusRcFile")
            : source === "unavailable"
              ? t("settings.cds.statusUnavailable")
              : t("settings.cds.statusNotConfigured");

  const busy = saving || clearing || source === "loading";

  return (
    <section
      id={id}
      data-testid="cds-api-credential-card"
      data-cds-credential-status={source}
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
            <h3 className="text-sm font-semibold text-sp-text">{t("settings.cds.title")}</h3>
            <p className="mt-0.5 text-xs text-sp-text-muted">{t("settings.cds.subtitle")}</p>
          </div>
        </div>
        <Badge
          variant="neutral"
          data-testid="cds-api-status-badge"
          className={cn("shrink-0 whitespace-nowrap", badgeClass)}
        >
          {source === "loading" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
          {isConfigured && <ShieldCheck className="h-3 w-3" aria-hidden="true" />}
          {source === "unavailable" && <AlertCircle className="h-3 w-3" aria-hidden="true" />}
          <span>{badgeLabel}</span>
        </Badge>
      </div>

      <div className="mt-3 space-y-2.5">
        <label
          htmlFor="cds-api-key-input"
          className="block text-xs font-medium text-sp-text-secondary"
        >
          {t("settings.cds.inputLabel")}
        </label>
        <input
          ref={inputRef}
          id="cds-api-key-input"
          type="password"
          data-testid="cds-api-key-input"
          value={draftKey}
          onChange={(e) => {
            setDraftKey(e.target.value);
            if (feedback) setFeedback(null);
          }}
          placeholder={t("settings.cds.inputPlaceholder")}
          spellCheck={false}
          autoComplete="off"
          disabled={busy}
          className="eo-settings-input w-full font-mono text-xs"
        />
        <p className="flex items-start gap-1.5 text-xs text-sp-text-muted">
          <ShieldCheck
            className="mt-0.5 h-3.5 w-3.5 shrink-0 text-sp-success-text"
            aria-hidden="true"
          />
          <span>{t("settings.cds.securityNote")}</span>
        </p>
      </div>

      <div className="mt-3 flex flex-wrap items-center gap-2">
        <Button
          type="button"
          size="sm"
          data-testid="cds-api-save-btn"
          loading={saving}
          loadingLabel={t("settings.cds.savingBtn")}
          disabled={busy || !draftKey}
          onClick={() => void handleSave()}
        >
          <Save className="h-3.5 w-3.5" aria-hidden="true" />
          <span>{t("settings.cds.saveBtn")}</span>
        </Button>

        <Button
          ref={clearBtnRef}
          type="button"
          size="sm"
          variant="outline"
          data-testid="cds-api-clear-btn"
          loading={clearing}
          loadingLabel={t("settings.cds.clearingBtn")}
          disabled={busy || source !== "keychain"}
          onClick={() => setClearConfirmOpen(true)}
        >
          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
          <span>{t("settings.cds.clearBtn")}</span>
        </Button>

        <a
          href={CDS_PORTAL_URL}
          target="_blank"
          rel="noopener noreferrer"
          data-testid="cds-api-portal-link"
          onClick={(e) => void handleOpenPortal(e)}
          className="ml-auto inline-flex items-center gap-1 text-xs font-medium text-sp-text underline decoration-sp-text-muted underline-offset-2 hover:text-sp-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <ExternalLink className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span>{t("settings.cds.portalLinkLabel")}</span>
        </a>
      </div>

      <Popconfirm
        open={clearConfirmOpen}
        anchorEl={clearBtnRef.current}
        title={t("settings.cds.clearConfirmTitle")}
        description={t("settings.cds.clearConfirmDesc")}
        confirmLabel={t("settings.cds.clearConfirmBtn")}
        cancelLabel={t("settings.cds.cancelBtn")}
        tone="danger"
        busy={clearing}
        testId="cds-api-clear-confirm"
        onConfirm={() => void handleClearConfirmed()}
        onCancel={() => setClearConfirmOpen(false)}
      />

      {feedback && (
        <p
          role={feedback.tone === "error" ? "alert" : "status"}
          data-testid="cds-api-feedback"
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
