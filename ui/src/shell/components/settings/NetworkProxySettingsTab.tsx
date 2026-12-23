import React, { useState, useEffect, useRef, useCallback, useMemo } from "react";
import {
  CheckCircle2,
  AlertCircle,
  Loader2,
  Activity,
  ExternalLink,
  RotateCcw,
} from "lucide-react";
import { t, useI18n, type MessageKey } from "@/i18n";
import { SpSelect } from "@/components/ui/SpSelect";
import type {
  GlobalProxyMode,
  NetworkScenePreset,
  SourceProxyOverride,
  SourceChannelId,
} from "../../api/types.ts";
import {
  DEFAULT_GLOBAL_PROXY_MODE,
  NETWORK_SCENE_PRESETS,
  PROXY_MODE_OPTIONS,
  KNOWN_NETWORK_SOURCES,
  SOURCE_OVERRIDE_OPTIONS,
  applyNetworkScenePreset,
  assembleManualProxyUrl,
  detectActiveNetworkScenePreset,
  normalizeSourceOverrides,
  parseManualProxyFields,
  resolveEffectiveChannelMode,
  validateProxyUrl,
  TEST_ENDPOINTS,
  projectProxyMode,
  PROBE_ERROR_REASONS,
} from "../../api/networkSettingsLogic.ts";
import {
  enqueueNetworkSettingsMutation,
  getLastKnownNetworkSettings,
  getNetworkSettings,
  saveNetworkSettings,
  subscribeNetworkSettingsChanges,
  probeProviderConnectivity,
  openExternalUrl,
  type NetworkSettings,
  type NetworkSettingsInput,
  type ProviderConnectivityOutcome,
} from "@/lib/bridge.ts";
import { isFixtureBackend } from "../../api";
import { useDelayedFlag } from "@/hooks/useLoadingPrimitives";

type ProbeStatus = {
  results: ProviderConnectivityOutcome["results"];
  tested_at: string;
};

type SaveToast = {
  kind: "success" | "error";
  message: string;
} | null;

function manualFieldsFromSettings(settings: NetworkSettings | null) {
  return parseManualProxyFields(settings?.proxy_url);
}

function anyRouteUsesManual(
  mode: GlobalProxyMode,
  overrides: Record<SourceChannelId, SourceProxyOverride>,
): boolean {
  if (mode === "manual") return true;
  return Object.values(overrides).some((v) => v === "manual");
}

function serializeOverridesKey(overrides: Record<SourceChannelId, SourceProxyOverride>): string {
  return KNOWN_NETWORK_SOURCES.map((s) => `${s.id}=${overrides[s.id]}`).join(",");
}

export function NetworkProxySettingsTab() {
  const { locale } = useI18n();
  const cachedSettings = getLastKnownNetworkSettings();
  const cachedManual = manualFieldsFromSettings(cachedSettings);
  const [globalMode, setGlobalMode] = useState<GlobalProxyMode>(
    cachedSettings ? projectProxyMode(cachedSettings) : DEFAULT_GLOBAL_PROXY_MODE,
  );
  const [manualScheme, setManualScheme] = useState(cachedManual.scheme);
  const manualSchemeRef = useRef(cachedManual.scheme);
  const [manualHost, setManualHost] = useState(cachedManual.host);
  const [manualPort, setManualPort] = useState(cachedManual.port);
  const [sourceOverrides, setSourceOverrides] = useState<
    Record<SourceChannelId, SourceProxyOverride>
  >(() => normalizeSourceOverrides(cachedSettings?.source_overrides));

  const [, setLoadedRawSettings] = useState<NetworkSettings | null>(cachedSettings);
  const loadedRawSettingsRef = useRef<NetworkSettings | null>(cachedSettings);
  const lastSavedSignatureRef = useRef<string>("");
  const mountedRef = useRef<boolean>(true);
  const debounceTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const probeEpochRef = useRef<number>(0);
  const pendingSaveRef = useRef<Promise<boolean> | null>(null);
  const lastSaveSucceededRef = useRef<boolean>(true);

  const [loadError, setLoadError] = useState<string | null>(null);
  const [validationError, setValidationError] = useState<string | null>(null);
  const [toast, setToast] = useState<SaveToast>(null);
  const [isSaving, setIsSaving] = useState(false);

  const [testingConnection, setTestingConnection] = useState(false);
  const [probeStatus, setProbeStatus] = useState<ProbeStatus | null>(null);
  const showSavingSpinner = useDelayedFlag(isSaving);
  const showTestingSpinner = useDelayedFlag(testingConnection);

  const invalidateStaleProbeState = useCallback(() => {
    probeEpochRef.current += 1;
    setProbeStatus(null);
    setTestingConnection(false);
  }, []);

  const showToast = useCallback((kind: "success" | "error", message: string) => {
    if (!mountedRef.current) return;
    if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
    setToast({ kind, message });
    toastTimerRef.current = setTimeout(() => {
      if (mountedRef.current) setToast(null);
    }, kind === "error" ? 5000 : 3000);
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (debounceTimerRef.current) clearTimeout(debounceTimerRef.current);
      if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
    };
  }, []);

  const proxyModeDirtyRef = useRef(false);
  const manualProxyDirtyRef = useRef(false);
  const overridesDirtyRef = useRef(false);

  useEffect(() => {
    let cancelled = false;
    void enqueueNetworkSettingsMutation(async () => {
      if (cancelled || !mountedRef.current) return;
      try {
        const net = await getNetworkSettings();
        if (cancelled || !mountedRef.current) return;
        if (net && net.ok) {
          setLoadedRawSettings(net);
          loadedRawSettingsRef.current = net;
          const mode = projectProxyMode(net);
          if (!proxyModeDirtyRef.current) {
            setGlobalMode(mode);
          }
          const loadedManual = manualFieldsFromSettings(net);
          if (loadedManual.hasPersistedUrl && !manualProxyDirtyRef.current) {
            manualSchemeRef.current = loadedManual.scheme;
            setManualScheme(loadedManual.scheme);
            setManualHost(loadedManual.host);
            setManualPort(loadedManual.port);
          }
          const normalizedOverrides = normalizeSourceOverrides(net.source_overrides);
          if (!overridesDirtyRef.current) {
            setSourceOverrides(normalizedOverrides);
          }
          if (
            !proxyModeDirtyRef.current &&
            !overridesDirtyRef.current
          ) {
            const loadedProxyUrl = net.proxy_url?.trim() || "";
            lastSavedSignatureRef.current = `${mode}|${mode !== "direct"}|${loadedProxyUrl}|${serializeOverridesKey(normalizedOverrides)}`;
          }
        } else {
          setLoadError(t("settings.network.loadFailed"));
        }
      } catch (err: any) {
        if (cancelled || !mountedRef.current) return;
        setLoadError(
          t("settings.network.loadError", {
            error: err?.message || t("settings.channels.backendError"),
          }),
        );
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    return subscribeNetworkSettingsChanges((updated) => {
      if (!updated || !mountedRef.current || pendingSaveRef.current) return;
      loadedRawSettingsRef.current = updated;
      setLoadedRawSettings(updated);
      setGlobalMode(projectProxyMode(updated));
      setSourceOverrides(normalizeSourceOverrides(updated.source_overrides));
    });
  }, []);

  const persistNetworkSettings = useCallback(
    async (
      targetMode: GlobalProxyMode,
      hostVal: string,
      portVal: string,
      targetOverrides: Record<SourceChannelId, SourceProxyOverride>,
      options?: { reportInvalid?: boolean; forceIncludeManualUrl?: boolean },
    ): Promise<boolean> => {
      const needsManualUrl = anyRouteUsesManual(targetMode, targetOverrides);
      const hasManualInput = Boolean(hostVal.trim()) || Boolean(portVal.trim());
      const validateManualUrl =
        needsManualUrl ||
        (Boolean(options?.forceIncludeManualUrl) && hasManualInput);
      const schemeVal = manualSchemeRef.current || manualScheme || "http";

      if (validateManualUrl) {
        const fullUrl = assembleManualProxyUrl(hostVal, portVal, schemeVal);
        const check = validateProxyUrl(fullUrl);
        if (!check.ok) {
          lastSaveSucceededRef.current = false;
          if (options?.reportInvalid) {
            const msg = check.error_zh || t("settings.network.invalidProxy");
            setValidationError(msg);
            showToast("error", msg);
          }
          return false;
        }
      }

      const nextProxyEnabled = targetMode !== "direct";
      const cleanOverrides = { ...targetOverrides };

      const saveTask = enqueueNetworkSettingsMutation(async (): Promise<boolean> => {
        if (mountedRef.current) {
          setValidationError(null);
          setIsSaving(true);
        }
        try {
          const fresh = await getNetworkSettings();
          if (!fresh || !fresh.ok) {
            lastSaveSucceededRef.current = false;
            if (mountedRef.current) {
              const msg = t("settings.network.missingBaseline");
              setValidationError(msg);
              showToast("error", msg);
            }
            return false;
          }

          loadedRawSettingsRef.current = fresh;
          if (mountedRef.current) {
            setLoadedRawSettings(fresh);
          }

          const keepManualUrl =
            Boolean(options?.forceIncludeManualUrl) ||
            needsManualUrl ||
            manualProxyDirtyRef.current ||
            Boolean(fresh.proxy_url?.trim());
          let nextProxyUrl = "";
          if (needsManualUrl) {
            const candidate = assembleManualProxyUrl(hostVal, portVal, schemeVal);
            nextProxyUrl = validateProxyUrl(candidate).normalizedUrl || candidate;
          } else if (keepManualUrl && hostVal.trim() && portVal.trim()) {
            const candidate = assembleManualProxyUrl(hostVal, portVal, schemeVal);
            const checked = validateProxyUrl(candidate);
            if (checked.ok) {
              nextProxyUrl = checked.normalizedUrl || candidate;
            }
          }
          const signature = `${targetMode}|${nextProxyEnabled}|${nextProxyUrl}|${serializeOverridesKey(cleanOverrides)}`;

          const freshMode = projectProxyMode(fresh);
          const freshOverrides = normalizeSourceOverrides(fresh.source_overrides);
          if (
            freshMode === targetMode &&
            fresh.proxy_enabled === nextProxyEnabled &&
            fresh.proxy_url === nextProxyUrl &&
            serializeOverridesKey(freshOverrides) === serializeOverridesKey(cleanOverrides)
          ) {
            lastSavedSignatureRef.current = signature;
            lastSaveSucceededRef.current = true;
            if (mountedRef.current) setLoadError(null);
            return true;
          }

          const payload: NetworkSettingsInput = {
            proxy_enabled: nextProxyEnabled,
            proxy_url: nextProxyUrl,
            global_mode: targetMode,
            source_overrides: cleanOverrides,
            cache_enabled: fresh.cache_enabled,
            cache_dir: fresh.cache_dir,
            cache_limit_mb: fresh.cache_limit_mb,
            tianditu_token: fresh.tianditu_token,
            asf_ssl_verify: fresh.asf_ssl_verify,
          };

          const saved = await saveNetworkSettings(payload);
          if (!saved.ok) {
            lastSaveSucceededRef.current = false;
            if (mountedRef.current) {
              const errMsg = t("settings.network.saveFailed", { error: saved.error });
              setValidationError(errMsg);
              showToast("error", errMsg);
            }
            return false;
          }

          const mergedSaved: NetworkSettings = {
            ...(saved && typeof saved === "object" ? saved : { ok: true }),
            ...payload,
          };
          loadedRawSettingsRef.current = mergedSaved;
          lastSavedSignatureRef.current = signature;
          lastSaveSucceededRef.current = true;
          if (mountedRef.current) {
            setLoadedRawSettings(mergedSaved);
            setLoadError(null);
            showToast("success", t("settings.network.autoSaved"));
          }
          return true;
        } catch (err: any) {
          lastSaveSucceededRef.current = false;
          if (mountedRef.current) {
            const errMsg = t("settings.network.saveFailed", {
              error: err?.message || t("settings.channels.backendError"),
            });
            setValidationError(errMsg);
            showToast("error", errMsg);
          }
          return false;
        } finally {
          if (mountedRef.current) setIsSaving(false);
        }
      });
      pendingSaveRef.current = saveTask;
      try {
        return await saveTask;
      } finally {
        if (pendingSaveRef.current === saveTask) {
          pendingSaveRef.current = null;
        }
      }
    },
    [showToast],
  );

  const handleSelectMode = (nextMode: GlobalProxyMode) => {
    if (debounceTimerRef.current) {
      clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    invalidateStaleProbeState();
    proxyModeDirtyRef.current = true;
    setGlobalMode(nextMode);
    setValidationError(null);
    void persistNetworkSettings(nextMode, manualHost, manualPort, sourceOverrides, {
      reportInvalid: anyRouteUsesManual(nextMode, sourceOverrides),
    });
  };

  const handleChannelOverrideChange = (
    channelId: SourceChannelId,
    nextOverride: SourceProxyOverride,
  ) => {
    if (debounceTimerRef.current) {
      clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    invalidateStaleProbeState();
    overridesDirtyRef.current = true;
    const nextOverrides: Record<SourceChannelId, SourceProxyOverride> = {
      ...sourceOverrides,
      [channelId]: nextOverride,
    };
    setSourceOverrides(nextOverrides);
    setValidationError(null);
    void persistNetworkSettings(globalMode, manualHost, manualPort, nextOverrides, {
      reportInvalid: anyRouteUsesManual(globalMode, nextOverrides),
    });
  };

  const handleSelectScenePreset = (preset: NetworkScenePreset) => {
    if (debounceTimerRef.current) {
      clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    invalidateStaleProbeState();
    proxyModeDirtyRef.current = true;
    overridesDirtyRef.current = true;
    const next = applyNetworkScenePreset(preset);
    setGlobalMode(next.global_mode);
    setSourceOverrides(next.source_overrides);
    setValidationError(null);
    void persistNetworkSettings(
      next.global_mode,
      manualHost,
      manualPort,
      next.source_overrides,
      { reportInvalid: anyRouteUsesManual(next.global_mode, next.source_overrides) },
    );
  };

  const handleResetChannelOverrides = () => {
    handleSelectScenePreset("smart_split");
  };

  const activePreset = useMemo(
    () => detectActiveNetworkScenePreset(globalMode, sourceOverrides),
    [globalMode, sourceOverrides],
  );

  const scheduleManualAutoSave = (nextHost: string, nextPort: string, schemeOverride?: string) => {
    if (debounceTimerRef.current) clearTimeout(debounceTimerRef.current);
    const fullUrl = assembleManualProxyUrl(
      nextHost,
      nextPort,
      schemeOverride ?? manualSchemeRef.current,
    );
    if (!validateProxyUrl(fullUrl).ok) return;
    debounceTimerRef.current = setTimeout(() => {
      void persistNetworkSettings(globalMode, nextHost, nextPort, sourceOverrides, {
        reportInvalid: false,
        forceIncludeManualUrl: true,
      });
    }, 550);
  };

  const handleManualBlur = () => {
    if (debounceTimerRef.current) {
      clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    if (manualProxyDirtyRef.current || anyRouteUsesManual(globalMode, sourceOverrides)) {
      void persistNetworkSettings(globalMode, manualHost, manualPort, sourceOverrides, {
        reportInvalid: true,
        forceIncludeManualUrl: true,
      });
    }
  };

  const handleRunConnectionTest = async () => {
    const hadPendingDebounce = debounceTimerRef.current !== null;
    if (debounceTimerRef.current) {
      clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }

    const needsManualUrl = anyRouteUsesManual(globalMode, sourceOverrides);
    const hasManualInput = Boolean(manualHost.trim()) || Boolean(manualPort.trim());
    const validateManual =
      needsManualUrl || (manualProxyDirtyRef.current && hasManualInput);
    const schemeVal = manualSchemeRef.current || manualScheme || "http";
    const candidateUrl = assembleManualProxyUrl(manualHost, manualPort, schemeVal);
    if (validateManual) {
      const check = validateProxyUrl(candidateUrl);
      if (!check.ok) {
        const msg = check.error_zh || t("settings.network.invalidProxy");
        setValidationError(msg);
        showToast("error", msg);
        return;
      }
    }

    probeEpochRef.current += 1;
    const epoch = probeEpochRef.current;
    setTestingConnection(true);
    setProbeStatus(null);
    try {
      while (pendingSaveRef.current && epoch === probeEpochRef.current) {
        const ok = await pendingSaveRef.current;
        if (!ok) {
          return;
        }
      }
      if (!mountedRef.current || epoch !== probeEpochRef.current) {
        return;
      }

      const expectedUrl = validateManual
        ? (validateProxyUrl(candidateUrl).normalizedUrl || candidateUrl)
        : (loadedRawSettingsRef.current?.proxy_url ?? "");
      const persisted = loadedRawSettingsRef.current;
      const isPersistedInSync =
        !hadPendingDebounce &&
        persisted !== null &&
        lastSaveSucceededRef.current &&
        projectProxyMode(persisted) === globalMode &&
        persisted.proxy_enabled === (globalMode !== "direct") &&
        serializeOverridesKey(normalizeSourceOverrides(persisted.source_overrides)) ===
          serializeOverridesKey(sourceOverrides) &&
        (!validateManual || (persisted.proxy_url ?? "") === expectedUrl);

      if (!isPersistedInSync) {
        const savedOk = await persistNetworkSettings(
          globalMode,
          manualHost,
          manualPort,
          sourceOverrides,
          {
            reportInvalid: true,
            forceIncludeManualUrl: manualProxyDirtyRef.current || needsManualUrl,
          },
        );
        if (!savedOk || !mountedRef.current || epoch !== probeEpochRef.current) {
          return;
        }
      }

      setValidationError(null);
      const outcome = await probeProviderConnectivity();
      if (!mountedRef.current || epoch !== probeEpochRef.current) {
        return;
      }
      if (outcome.ok) {
        setProbeStatus({
          results: outcome.results,
          tested_at: new Date().toLocaleTimeString(locale, { hour12: false }),
        });
      } else {
        setValidationError(t("settings.network.probeFailed", { error: outcome.error }));
      }
    } catch (err: any) {
      if (!mountedRef.current || epoch !== probeEpochRef.current) {
        return;
      }
      setValidationError(
        t("settings.network.probeFailed", {
          error: err?.message || t("settings.network.probeServiceError"),
        }),
      );
    } finally {
      if (mountedRef.current && epoch === probeEpochRef.current) {
        setTestingConnection(false);
      }
    }
  };

  const handleOpenProviderSite = async (site: string) => {
    const result = await openExternalUrl(site);
    if (!result.ok) setValidationError(t("settings.network.providerSiteFailed"));
  };

  const overrideOptions = useMemo(
    () =>
      SOURCE_OVERRIDE_OPTIONS.map((opt) => ({
        value: opt.value,
        label: t(`shared.networkSettings.sourceOverrides.${opt.value}` as MessageKey),
      })),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [locale],
  );

  return (
    <div className="eo-settings-layout">
      {/* EOStage SettingsPageHeader */}
      <div className="eo-settings-page-header">
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <div className="flex items-center gap-2 flex-wrap">
            <h2 className="text-[24px] font-bold text-sp-text tracking-[-0.02em] leading-tight">
              {t("settings.network.title")}
            </h2>
            {Boolean(import.meta.env?.DEV && isFixtureBackend()) && (
              <span className="inline-flex items-center gap-1 rounded-full border border-sp-line bg-sp-canvas px-3 py-1 text-xs text-sp-text-muted">
                <span className="h-2 w-2 rounded-full bg-sp-status-warning" />
                <span>{t("settings.accounts.developmentFixture")}</span>
              </span>
            )}
          </div>
          <p className="text-[13px] leading-relaxed text-sp-text-secondary">
            {t("settings.network.description")}
          </p>
        </div>
      </div>

      {loadError && (
        <div className="flex items-center gap-2 rounded-sp-md border border-sp-line bg-sp-warning-bg p-3 text-xs text-sp-warning-text">
          <AlertCircle className="h-4 w-4 shrink-0" />
          <span>{loadError}</span>
        </div>
      )}

      {/* 0. 一键网络场景预设（3 档场景化预设，零复杂配置负担） */}
      <div className="eo-settings-section" data-testid="network-scene-presets-section">
        <div className="flex flex-col gap-1">
          <h3 className="text-[13px] font-semibold text-sp-text-secondary">
            {t("settings.network.presetsTitle")}
          </h3>
          <p className="text-xs leading-relaxed text-sp-text-muted">
            {t("settings.network.presetsDescription")}
          </p>
        </div>

        <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
          {NETWORK_SCENE_PRESETS.map((preset) => {
            const isActive = activePreset === preset;
            return (
              <button
                key={preset}
                type="button"
                data-testid={`network-preset-${preset}`}
                aria-pressed={isActive}
                onClick={() => handleSelectScenePreset(preset)}
                className={`flex flex-col items-start gap-2 rounded-card border p-3 text-left text-[13px] transition-colors duration-200 cursor-pointer ${
                  isActive
                    ? "border-sp-accent bg-sp-surface-muted"
                    : "border-sp-line bg-sp-surface hover:bg-sp-hover"
                }`}
              >
                <div className="flex w-full items-center justify-between gap-2">
                  <div className="flex min-w-0 flex-wrap items-center gap-2">
                    <span className="font-semibold text-sp-text">
                      {t(`settings.network.presets.${preset}.title` as MessageKey)}
                    </span>
                    {preset === "smart_split" && (
                      <span className="inline-flex shrink-0 items-center rounded-full border border-sp-line bg-sp-canvas px-2 py-0 text-xs text-sp-accent-strong">
                        {t("settings.network.presets.smart_split.badge")}
                      </span>
                    )}
                  </div>
                  {isActive && (
                    <CheckCircle2
                      className="h-4 w-4 shrink-0 text-sp-accent-fill"
                      aria-hidden="true"
                    />
                  )}
                </div>
                <span className="text-xs leading-relaxed text-sp-text-secondary">
                  {t(`settings.network.presets.${preset}.description` as MessageKey)}
                </span>
              </button>
            );
          })}
        </div>
        <p className="text-xs leading-relaxed text-sp-text-muted">
          {t("settings.network.aiBoundaryNote")}
        </p>
      </div>

      {/* 1. 全局默认出站模式 + 可选手动 HTTP 代理地址 */}
      <div className="eo-settings-section">
        <h3 className="text-[13px] font-semibold text-sp-text-secondary">
          {t("settings.network.modeTitle")}
        </h3>

        <div className="eo-settings-card">
          <div className="eo-settings-card-content">
            <div className="eo-settings-card-row eo-settings-card-row-static">
              <div className="flex items-center justify-between gap-4">
                <h4 className="min-w-0 flex-1 text-[14px] font-normal text-sp-text">
                  {t("settings.network.outboundModeTitle")}
                </h4>

                <div className="eo-segmented-track shrink-0">
                  {PROXY_MODE_OPTIONS.map((opt) => (
                    <label
                      key={opt.value}
                      data-active={globalMode === opt.value}
                      className="eo-segmented-pill h-[26px] px-3 text-[13px] cursor-pointer select-none"
                    >
                      <input
                        type="radio"
                        name="global_proxy_mode"
                        value={opt.value}
                        checked={globalMode === opt.value}
                        onChange={() => handleSelectMode(opt.value)}
                        className="sr-only"
                      />
                      <span
                        className="eo-bold-reserve"
                        data-label={t(`settings.network.modes.${opt.value}` as MessageKey)}
                      >
                        <span>{t(`settings.network.modes.${opt.value}` as MessageKey)}</span>
                      </span>
                    </label>
                  ))}
                </div>
              </div>
            </div>

            <p className="mt-2 text-xs leading-relaxed text-sp-text-muted">
              {t("settings.network.autoSaveHint")}
            </p>

            {/* 手动 HTTP 代理地址（始终保留可编辑，以便全球直连时为 GEE / Bhoonidhi 单独指定手动代理） */}
            <div className="eo-settings-card-row eo-settings-card-row-static border-t border-sp-divider">
              <div className="flex flex-col gap-1">
                <div className="text-[13px] font-semibold text-sp-text">
                  {t("settings.network.manualTitle")}
                </div>
                <p className="text-xs leading-relaxed text-sp-text-muted">
                  {t("settings.network.manualHint")}
                </p>
              </div>
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                <div className="sm:col-span-2 space-y-1">
                  <label
                    htmlFor="network-proxy-host"
                    className="block text-[13px] text-sp-text-secondary"
                  >
                    {t("settings.network.host")}
                  </label>
                  <input
                    id="network-proxy-host"
                    type="text"
                    placeholder={t("settings.network.hostPlaceholder")}
                    value={manualHost}
                    onChange={(e) => {
                      const next = e.target.value;
                      const explicitScheme = next.trim().match(/^([a-z][a-z0-9+.-]*):\/\//i);
                      if (explicitScheme) {
                        const normalizedScheme = explicitScheme[1].toLowerCase();
                        manualSchemeRef.current = normalizedScheme;
                        setManualScheme(normalizedScheme);
                      }
                      invalidateStaleProbeState();
                      manualProxyDirtyRef.current = true;
                      setManualHost(next);
                      setValidationError(null);
                      scheduleManualAutoSave(
                        next,
                        manualPort,
                        explicitScheme ? explicitScheme[1].toLowerCase() : undefined,
                      );
                    }}
                    onBlur={handleManualBlur}
                    className="eo-settings-input w-full font-mono text-[13px] placeholder:font-sans"
                  />
                </div>
                <div className="space-y-1">
                  <label
                    htmlFor="network-proxy-port"
                    className="block text-[13px] text-sp-text-secondary"
                  >
                    {t("settings.network.port")}
                  </label>
                  <input
                    id="network-proxy-port"
                    type="text"
                    placeholder={t("settings.network.portPlaceholder")}
                    value={manualPort}
                    onChange={(e) => {
                      const next = e.target.value;
                      invalidateStaleProbeState();
                      manualProxyDirtyRef.current = true;
                      setManualPort(next);
                      setValidationError(null);
                      scheduleManualAutoSave(manualHost, next);
                    }}
                    onBlur={handleManualBlur}
                    className="eo-settings-input w-full font-mono text-[13px] placeholder:font-sans"
                  />
                </div>
              </div>
            </div>
          </div>

          <div className="eo-settings-card-beard">
            <div className="flex h-5 min-w-0 items-center">
              {showSavingSpinner ? (
                <span
                  role="status"
                  className="inline-flex min-w-0 max-w-full items-center gap-1 text-xs text-sp-text-secondary"
                >
                  <Loader2 className="h-4 w-4 shrink-0 animate-spin" />
                  <span className="min-w-0 truncate">{t("settings.network.saving")}</span>
                </span>
              ) : toast && toast.kind !== "error" ? (
                <span
                  role="status"
                  data-testid="network-autosave-toast"
                  title={toast.message}
                  className="inline-flex min-w-0 max-w-full items-center gap-1 text-xs text-sp-success-text"
                >
                  <CheckCircle2 className="h-4 w-4 shrink-0" />
                  <span className="min-w-0 truncate">{toast.message}</span>
                </span>
              ) : validationError ? (
                <span
                  role="alert"
                  title={validationError}
                  className="inline-flex min-w-0 max-w-full items-center gap-1 text-xs text-sp-danger-text"
                >
                  <AlertCircle className="h-4 w-4 shrink-0" />
                  <span className="min-w-0 truncate">{validationError}</span>
                </span>
              ) : null}
            </div>
          </div>
        </div>
      </div>

      {/* 2. 按数据源独立分流与连通性统一卡片（9 通道 1:1 对应） */}
      <div className="eo-settings-section" data-testid="network-channel-overrides-section">
        <div className="flex flex-wrap items-start justify-between gap-4">
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <h3 className="text-[13px] font-semibold text-sp-text-secondary">
              {t("settings.network.overridesTitle")}
            </h3>
            <p className="text-[13px] text-sp-text-secondary">
              {t("settings.network.overridesDescription")}
            </p>
          </div>
          <div className="flex shrink-0 flex-wrap items-center gap-2">
            <button
              type="button"
              data-testid="network-test-connection"
              onClick={handleRunConnectionTest}
              disabled={testingConnection}
              aria-busy={testingConnection}
              className="eo-settings-btn-secondary min-w-[116px] justify-center shrink-0 disabled:opacity-50"
            >
              {showTestingSpinner ? (
                <Loader2 className="h-4 w-4 shrink-0 animate-spin" />
              ) : (
                <Activity className="h-4 w-4 shrink-0" />
              )}
              <span>{t("settings.network.testConnection")}</span>
            </button>
            <button
              type="button"
              data-testid="network-reset-channel-defaults"
              onClick={handleResetChannelOverrides}
              className="eo-settings-btn-secondary shrink-0"
            >
              <RotateCcw className="h-4 w-4 shrink-0" />
              <span>{t("settings.network.overridesReset")}</span>
            </button>
          </div>
        </div>

        <div className="eo-settings-card" data-testid="network-channel-overrides-card">
          <div
            className={`eo-settings-card-content divide-y divide-sp-divider transition-opacity duration-200 ${
              testingConnection && probeStatus ? "opacity-60" : ""
            }`}
          >
            {KNOWN_NETWORK_SOURCES.map((src) => {
              const currentOverride = sourceOverrides[src.id] ?? src.default_override;
              const effectiveMode = resolveEffectiveChannelMode(globalMode, currentOverride);
              const effectiveBadgeClass =
                effectiveMode === "direct"
                  ? "border-sp-line bg-sp-canvas text-sp-text-secondary"
                  : effectiveMode === "system"
                    ? "border-sp-line bg-sp-surface-muted text-sp-accent-fill"
                    : "border-sp-line bg-sp-warning-bg text-sp-warning-text";
              const ep =
                TEST_ENDPOINTS.find((item) => item.id === src.probeId) ?? {
                  id: src.probeId,
                  name: t(`settings.network.channels.${src.id}` as MessageKey),
                  site: src.site,
                };
              const result = probeStatus?.results.find((r) => r.id === ep.id);
              const reason =
                result && !result.ok
                  ? result.error_code in PROBE_ERROR_REASONS
                    ? t(`settings.network.probeReasons.${result.error_code}` as MessageKey)
                    : t("settings.network.genericProbeFailure", { code: result.error_code })
                  : undefined;
              return (
                <div
                  key={src.id}
                  data-testid={`network-channel-row-${src.id}`}
                  className="grid grid-cols-1 gap-2 px-3 py-2 sm:grid-cols-[minmax(0,1fr)_104px_auto_132px] sm:items-center sm:gap-3"
                >
                  <div className="flex min-w-0 flex-col gap-1">
                    <div className="flex min-w-0 items-center">
                      <a
                        href={ep.site}
                        data-testid={`network-channel-link-${src.id}`}
                        onClick={(event) => {
                          event.preventDefault();
                          void handleOpenProviderSite(ep.site);
                        }}
                        className="inline-flex min-w-0 max-w-full items-center gap-1 text-[13px] text-sp-text hover:text-sp-accent-strong cursor-pointer"
                        title={ep.site}
                      >
                        <h4 className="min-w-0 truncate text-[13px] font-normal text-current">
                          {t(`settings.network.channels.${src.id}` as MessageKey)}
                        </h4>
                        <ExternalLink className="h-3 w-3 shrink-0 opacity-60" aria-hidden="true" />
                      </a>
                    </div>
                    <p
                      data-testid={`network-channel-subtitle-${src.id}`}
                      className="truncate text-xs text-sp-text-muted"
                      title={t(`settings.network.channelSubtitles.${src.id}` as MessageKey)}
                    >
                      {t(`settings.network.channelSubtitles.${src.id}` as MessageKey)}
                    </p>
                  </div>
                  <div
                    data-testid={`network-probe-status-${src.id}`}
                    className="flex min-w-[104px] items-center justify-start sm:justify-end gap-2 font-mono text-xs whitespace-nowrap"
                  >
                    {testingConnection && !probeStatus ? (
                      <span className="inline-flex items-center gap-1 text-sp-text-muted">
                        <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" />
                        <span>{t("settings.network.probing")}</span>
                      </span>
                    ) : !probeStatus ? (
                      <span className="text-sp-text-muted">{t("settings.network.notProbed")}</span>
                    ) : !result ? (
                      <span className="text-sp-text-muted">—</span>
                    ) : result.ok ? (
                      <>
                        <span className="text-sp-success-text tabular-nums">{result.latency_ms} ms</span>
                        <CheckCircle2
                          className="h-4 w-4 shrink-0 text-sp-success-text"
                          aria-label={t("settings.network.reachable")}
                        />
                      </>
                    ) : (
                      <span
                        className="inline-flex items-center gap-1 text-sp-danger-text"
                        title={reason}
                      >
                        <AlertCircle
                          className="h-4 w-4 shrink-0"
                          aria-label={t("settings.network.unreachable")}
                        />
                        <span>
                          {result.error_code === "timeout" ||
                          result.error_code === "probe_deadline_exceeded"
                            ? t("settings.network.statusTimeout")
                            : result.error_code === "tls_error"
                              ? t("settings.network.statusTlsError")
                              : result.error_code === "proxy_configuration_rejected"
                                ? t("settings.network.statusProxyRejected")
                                : t("settings.network.unreachable")}
                        </span>
                      </span>
                    )}
                  </div>
                  <div className="flex items-center justify-start sm:justify-end gap-2 sm:contents">
                    <span
                      data-testid={`network-channel-effective-${src.id}`}
                      className={`inline-flex shrink-0 items-center rounded-full border px-2 py-0 text-xs whitespace-nowrap ${effectiveBadgeClass}`}
                    >
                      {t(`settings.network.effectiveRoutes.${effectiveMode}` as MessageKey)}
                    </span>
                    <SpSelect
                      data-testid={`network-channel-select-${src.id}`}
                      aria-label={t(`settings.network.channels.${src.id}` as MessageKey)}
                      value={currentOverride}
                      onChange={(nextVal) =>
                        handleChannelOverrideChange(
                          src.id,
                          nextVal as SourceProxyOverride,
                        )
                      }
                      options={overrideOptions}
                      className="w-[132px] shrink-0"
                    />
                  </div>
                </div>
              );
            })}
          </div>
          {probeStatus && (
            <div className="eo-settings-card-beard" data-testid="network-probe-timestamp">
              <span className="font-mono text-xs">
                {t("settings.network.probeTime", { time: probeStatus.tested_at })}
              </span>
            </div>
          )}
        </div>
      </div>

      {toast && toast.kind === "error" && (
        <div
          role="alert"
          data-testid="network-autosave-toast"
          className="fixed bottom-6 right-6 z-50 flex max-w-sm items-center gap-2 rounded-sp-md border border-sp-line bg-sp-danger-bg px-3 py-2 text-[13px] text-sp-danger-text shadow-card"
        >
          <AlertCircle className="h-4 w-4 shrink-0 text-sp-danger-text" />
          <span>{toast.message}</span>
        </div>
      )}
    </div>
  );
}
