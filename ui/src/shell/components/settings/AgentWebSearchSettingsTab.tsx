import React, { useCallback, useEffect, useState } from "react";
import { Check, Globe, KeyRound, RefreshCw, ShieldAlert } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { explainErrorCode, explainMessageKey } from "@/shell/api/errorExplanations";
import {
  loadAgentWebSearchSettings,
  saveAgentWebSearchSettings,
  testAgentWebSearchConnection,
} from "@/lib/bridge";
import type {
  AgentWebSearchProvider,
  AgentWebSearchSettingsView,
  AgentWebSearchTestResult,
} from "@/shell/api/agentBridgeTypes";

const PROVIDERS: readonly AgentWebSearchProvider[] = [
  "auto",
  "tavily",
  "exa",
  "serper",
  "brave",
  "searxng",
];

type ByokProvider = "tavily" | "exa" | "serper" | "brave";

const BYOK_PROVIDERS: readonly ByokProvider[] = ["tavily", "exa", "serper", "brave"];

function isByokProvider(p: AgentWebSearchProvider): p is ByokProvider {
  return p === "tavily" || p === "exa" || p === "serper" || p === "brave";
}

function extractNonEmptyString(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function formatWebSearchError(err: unknown, fallback: string): string {
  const direct = extractNonEmptyString(err);
  if (direct) return direct;
  if (err instanceof Error) {
    return extractNonEmptyString(err.message) ?? fallback;
  }
  if (err && typeof err === "object") {
    const record = err as Record<string, unknown>;
    const detail =
      extractNonEmptyString(record.reason_zh) ??
      extractNonEmptyString(record.message) ??
      extractNonEmptyString(record.error) ??
      extractNonEmptyString(record.context) ??
      explainErrorCode(typeof record.code === "string" ? record.code : null) ??
      explainMessageKey(record.message_key) ??
      extractNonEmptyString(record.code);
    if (detail) return detail;
  }
  return fallback;
}

export function AgentWebSearchSettingsTab() {
  const { t } = useI18n();
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [settings, setSettings] = useState<AgentWebSearchSettingsView>({
    enabled: true,
    provider: "auto",
    searxng_url: "",
    allow_local_searxng: false,
    api_keys_ready: {
      tavily: false,
      exa: false,
      serper: false,
      brave: false,
    },
  });
  const [editingKeyProvider, setEditingKeyProvider] = useState<ByokProvider>("tavily");
  const [keyDrafts, setKeyDrafts] = useState<Partial<Record<ByokProvider, string>>>({});
  const [clearedKeys, setClearedKeys] = useState<Partial<Record<ByokProvider, boolean>>>({});
  const [statusMessage, setStatusMessage] = useState<{
    tone: "ok" | "error";
    text: string;
  } | null>(null);

  useEffect(() => {
    let active = true;
    loadAgentWebSearchSettings()
      .then((view) => {
        if (!active) return;
        setSettings(view);
        if (isByokProvider(view.provider)) {
          setEditingKeyProvider(view.provider);
        }
      })
      .catch((err) => {
        if (!active) return;
        setStatusMessage({
          tone: "error",
          text: formatWebSearchError(
            err,
            t("errors.messageKeys.application_service.invalid_request")
          ),
        });
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, []);

  const activeByokTarget: ByokProvider = isByokProvider(settings.provider)
    ? settings.provider
    : editingKeyProvider;

  const persistSettings = useCallback(
    async (
      nextView: AgentWebSearchSettingsView,
      nextDrafts: Partial<Record<ByokProvider, string>>,
      nextCleared: Partial<Record<ByokProvider, boolean>>,
      announceSaved = true
    ): Promise<boolean> => {
      setSaving(true);
      try {
        const apiKeysPayload: Record<string, string | null> = {};
        for (const provider of BYOK_PROVIDERS) {
          if (nextCleared[provider]) {
            apiKeysPayload[provider] = "";
          } else {
            const draft = (nextDrafts[provider] ?? "").trim();
            if (draft.length > 0) {
              apiKeysPayload[provider] = draft;
            }
          }
        }
        const updated = await saveAgentWebSearchSettings({
          enabled: nextView.enabled,
          provider: nextView.provider,
          searxng_url: nextView.searxng_url.trim(),
          allow_local_searxng: nextView.allow_local_searxng,
          api_keys: apiKeysPayload,
        });
        setSettings(updated);
        setKeyDrafts({});
        setClearedKeys({});
        if (announceSaved) {
          setStatusMessage({
            tone: "ok",
            text: t("settings.webSearch.savedBanner"),
          });
        }
        return true;
      } catch (err) {
        const detail = formatWebSearchError(
          err,
          t("errors.messageKeys.application_service.invalid_request")
        );
        setStatusMessage({
          tone: "error",
          text: t("settings.webSearch.saveFailed", { message: detail }),
        });
        return false;
      } finally {
        setSaving(false);
      }
    },
    [t]
  );

  const handleToggleEnabled = () => {
    const next = { ...settings, enabled: !settings.enabled };
    setSettings(next);
    void persistSettings(next, keyDrafts, clearedKeys, true);
  };

  const handleSelectProvider = (provider: AgentWebSearchProvider) => {
    if (isByokProvider(provider)) {
      setEditingKeyProvider(provider);
    }
    setSettings((prev) => ({ ...prev, provider }));
    setStatusMessage(null);
  };

  const handleClearActiveKey = async () => {
    const nextCleared = { ...clearedKeys, [activeByokTarget]: true };
    const nextDrafts = { ...keyDrafts, [activeByokTarget]: "" };
    setClearedKeys(nextCleared);
    setKeyDrafts(nextDrafts);
    await persistSettings(settings, nextDrafts, nextCleared, true);
  };

  const handleTestConnection = async () => {
    setTesting(true);
    setStatusMessage(null);
    try {
      const savedOk = await persistSettings(settings, keyDrafts, clearedKeys, false);
      if (!savedOk) {
        return;
      }
      const res: AgentWebSearchTestResult = await testAgentWebSearchConnection();
      if (res.ok) {
        setStatusMessage({
          tone: "ok",
          text: t("settings.webSearch.testSuccess", {
            provider: res.provider,
            count: String(res.result_count),
            latency: String(res.latency_ms),
          }),
        });
      } else {
        setStatusMessage({
          tone: "error",
          text: t("settings.webSearch.testFailed", { message: res.message }),
        });
      }
    } catch (err) {
      setStatusMessage({
        tone: "error",
        text: t("settings.webSearch.testFailed", {
          message: formatWebSearchError(
            err,
            t("errors.messageKeys.application_service.invalid_request")
          ),
        }),
      });
    } finally {
      setTesting(false);
    }
  };

  const keyReady = settings.api_keys_ready[activeByokTarget];

  return (
    <div className="eo-settings-layout" data-testid="web-search-settings-tab">
      <div className="eo-settings-page-header">
        <div className="flex items-center gap-3">
          <h2 className="text-[24px] font-bold text-sp-text tracking-[-0.02em] leading-tight">
            {t("settings.webSearch.title")}
          </h2>
          <span
            data-testid="web-search-enabled-badge"
            className={cn(
              "inline-flex items-center gap-1 rounded-sp-sm border px-2 py-1 text-xs",
              settings.enabled
                ? "border-sp-line bg-sp-surface text-sp-text"
                : "border-sp-line bg-sp-canvas text-sp-text-muted"
            )}
          >
            <Globe className="h-3 w-3 shrink-0" aria-hidden="true" />
            <span>
              {t(
                settings.enabled
                  ? "settings.webSearch.enabledBadge"
                  : "settings.webSearch.disabledBadge"
              )}
            </span>
          </span>
        </div>
        <p className="mt-1 text-xs text-sp-text-secondary">
          {t("settings.webSearch.description")}
        </p>
      </div>

      <div className="eo-settings-section">
        <div className="eo-settings-card">
          <div className="eo-settings-card-content">
            {/* Enable / Disable Toggle */}
            <div className="eo-settings-card-row">
              <div className="flex items-center justify-between gap-4">
                <div className="flex min-w-0 flex-1 flex-col gap-1">
                  <h4 className="text-[14px] font-normal text-sp-text">
                    {t("settings.webSearch.enableLabel")}
                  </h4>
                  <div className="text-[12.5px] text-sp-text-secondary">
                    {t("settings.webSearch.enableHint")}
                  </div>
                </div>
                <button
                  type="button"
                  role="switch"
                  aria-checked={settings.enabled}
                  data-testid="web-search-enable-toggle"
                  disabled={loading || saving}
                  onClick={handleToggleEnabled}
                  className={cn(
                    "relative inline-flex h-6 w-11 shrink-0 cursor-pointer items-center rounded-full border border-sp-line transition-colors disabled:opacity-50",
                    settings.enabled ? "bg-sp-accent" : "bg-sp-canvas"
                  )}
                >
                  <span
                    className={cn(
                      "inline-block h-4 w-4 rounded-full bg-sp-surface transition-transform",
                      settings.enabled ? "translate-x-6" : "translate-x-1"
                    )}
                  />
                </button>
              </div>
            </div>

            {/* Provider Selector */}
            <div className="eo-settings-card-row">
              <div className="flex flex-col gap-2">
                <div className="flex flex-col gap-1">
                  <h4 className="text-[14px] font-normal text-sp-text">
                    {t("settings.webSearch.providerLabel")}
                  </h4>
                  <div className="text-[12.5px] text-sp-text-secondary">
                    {t("settings.webSearch.providerHint")}
                  </div>
                </div>

                <div
                  className="flex flex-wrap gap-2 pt-1"
                  role="group"
                  aria-label={t("settings.webSearch.providerLabel")}
                >
                  {PROVIDERS.map((p) => {
                    const active = settings.provider === p;
                    return (
                      <button
                        key={p}
                        type="button"
                        data-testid={`web-search-provider-${p}`}
                        aria-pressed={active}
                        data-active={active}
                        onClick={() => handleSelectProvider(p)}
                        className={cn(
                          "inline-flex items-center gap-1 rounded-sp-sm border px-3 py-1 text-xs cursor-pointer transition-colors",
                          active
                            ? "border-sp-accent bg-sp-surface text-sp-text"
                            : "border-sp-line bg-sp-canvas text-sp-text-secondary hover:text-sp-text"
                        )}
                      >
                        {active && <Check className="h-3 w-3 shrink-0" aria-hidden="true" />}
                        <span>{t(`settings.webSearch.providers.${p}`)}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>

            {/* BYOK API Key Management */}
            {settings.provider !== "searxng" && (
              <div className="eo-settings-card-row">
                <div className="flex flex-col gap-2">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <KeyRound className="h-3.5 w-3.5 text-sp-text-secondary" aria-hidden="true" />
                      <h4 className="text-[14px] font-normal text-sp-text">
                        {t("settings.webSearch.apiKeyLabel", {
                          provider: t(`settings.webSearch.providers.${activeByokTarget}`),
                        })}
                      </h4>
                    </div>
                    <span
                      data-testid="web-search-key-status"
                      className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-canvas px-2 py-1 text-xs text-sp-text-secondary"
                    >
                      {t(
                        keyReady
                          ? "settings.webSearch.apiKeyConfigured"
                          : "settings.webSearch.apiKeyNotSet"
                      )}
                    </span>
                  </div>

                  {settings.provider === "auto" && (
                    <div className="eo-segmented-track w-fit">
                      {BYOK_PROVIDERS.map((p) => (
                        <button
                          key={p}
                          type="button"
                          data-testid={`web-search-byok-slot-${p}`}
                          data-active={activeByokTarget === p}
                          aria-pressed={activeByokTarget === p}
                          onClick={() => setEditingKeyProvider(p)}
                          className="eo-segmented-pill h-[26px] px-3 text-xs cursor-pointer"
                        >
                          <span>
                            {t(`settings.webSearch.providers.${p}`)}
                            {settings.api_keys_ready[p] ? " •" : ""}
                          </span>
                        </button>
                      ))}
                    </div>
                  )}

                  <div className="flex items-center gap-2">
                    <input
                      type="password"
                      data-testid="web-search-api-key-input"
                      autoComplete="off"
                      value={keyDrafts[activeByokTarget] ?? ""}
                      onChange={(e) => {
                        const val = e.target.value;
                        setClearedKeys((prev) => ({ ...prev, [activeByokTarget]: false }));
                        setKeyDrafts((prev) => ({ ...prev, [activeByokTarget]: val }));
                      }}
                      placeholder={t("settings.webSearch.apiKeyPlaceholder")}
                      className="flex-1 min-w-0 rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 text-xs text-sp-text placeholder:text-sp-text-muted focus:outline-none focus:border-sp-accent"
                    />
                    {keyReady && (
                      <button
                        type="button"
                        data-testid="web-search-clear-key-btn"
                        disabled={saving}
                        onClick={() => void handleClearActiveKey()}
                        className="eo-settings-btn-secondary shrink-0 disabled:opacity-50"
                      >
                        {t("settings.webSearch.clearKeyButton")}
                      </button>
                    )}
                  </div>
                </div>
              </div>
            )}

            {/* SearXNG Configuration */}
            {(settings.provider === "searxng" || settings.provider === "auto") && (
              <div className="eo-settings-card-row">
                <div className="flex flex-col gap-2">
                  <h4 className="text-[14px] font-normal text-sp-text">
                    {t("settings.webSearch.searxngUrlLabel")}
                  </h4>
                  <input
                    type="url"
                    data-testid="web-search-searxng-url-input"
                    value={settings.searxng_url}
                    onChange={(e) =>
                      setSettings((prev) => ({ ...prev, searxng_url: e.target.value }))
                    }
                    placeholder={t("settings.webSearch.searxngUrlPlaceholder")}
                    className="w-full rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 text-xs text-sp-text placeholder:text-sp-text-muted focus:outline-none focus:border-sp-accent"
                  />
                  <label className="flex items-start gap-2 pt-1 cursor-pointer">
                    <input
                      type="checkbox"
                      data-testid="web-search-allow-local-searxng"
                      checked={settings.allow_local_searxng}
                      onChange={(e) =>
                        setSettings((prev) => ({
                          ...prev,
                          allow_local_searxng: e.target.checked,
                        }))
                      }
                      className="mt-1 shrink-0"
                    />
                    <span className="flex flex-col gap-1 text-xs">
                      <span className="text-sp-text">
                        {t("settings.webSearch.allowLocalSearxngLabel")}
                      </span>
                      <span className="inline-flex items-center gap-1 text-sp-text-secondary">
                        <ShieldAlert className="h-3 w-3 shrink-0" aria-hidden="true" />
                        <span>{t("settings.webSearch.allowLocalSearxngHint")}</span>
                      </span>
                    </span>
                  </label>
                </div>
              </div>
            )}

            {/* Actions + Zero-Jump Inline Status Slot */}
            <div className="eo-settings-card-row">
              <div className="flex flex-col gap-2">
                <div className="flex items-center justify-between gap-3">
                  <button
                    type="button"
                    data-testid="web-search-test-btn"
                    disabled={loading || saving || testing}
                    onClick={() => void handleTestConnection()}
                    className="eo-settings-btn-secondary inline-flex items-center gap-2 disabled:opacity-50"
                  >
                    <RefreshCw
                      className={cn("h-3.5 w-3.5 shrink-0", testing && "animate-spin")}
                      aria-hidden="true"
                    />
                    <span>
                      {t(
                        testing
                          ? "settings.webSearch.testingButton"
                          : "settings.webSearch.testButton"
                      )}
                    </span>
                  </button>

                  <button
                    type="button"
                    data-testid="web-search-save-btn"
                    disabled={loading || saving}
                    onClick={() => void persistSettings(settings, keyDrafts, clearedKeys, true)}
                    className="eo-settings-btn-primary disabled:opacity-50"
                  >
                    {t("settings.webSearch.saveKeyButton")}
                  </button>
                </div>

                {/* Fixed min-height slot prevents layout shift on feedback updates */}
                <div
                  data-testid="web-search-status-banner"
                  role="status"
                  className="min-h-[28px] flex items-center text-xs"
                >
                  {statusMessage && (
                    <span
                      className={cn(
                        "rounded-sp-sm border border-sp-line px-2 py-1",
                        statusMessage.tone === "ok"
                          ? "bg-sp-success-bg text-sp-success-text"
                          : "bg-sp-danger-bg text-sp-danger-text"
                      )}
                    >
                      {statusMessage.text}
                    </span>
                  )}
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
