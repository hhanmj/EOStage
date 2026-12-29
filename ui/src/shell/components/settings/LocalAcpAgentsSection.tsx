/**
 * LocalAcpAgentsSection.tsx
 * Local ACP Agent discovery & configuration section embedded inside the
 * SettingsModal `models` category (zero new topbar or primary sidebar items).
 *
 * Strictly obeys W5-4/W5-5 Settings token rules:
 * - Only `eo-settings-section` / `eo-settings-card` / `eo-settings-card-row`
 * - Only `sp-*` semantic color tokens, 4px spacing scale, `font-normal`/`font-semibold`/`font-bold`
 * - Controls use `text-[13px]`, badges/hints >= `text-xs`
 * - Zero hand-drawn `<svg>` (lucide-react icons only)
 */

import React, { useCallback, useEffect, useState } from "react";
import {
  Activity,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  Loader2,
  Plus,
  RefreshCw,
  Terminal,
  Trash2,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { isTauriDesktopHost } from "@/lib/bridge.ts";
import {
  acpDiscoverAdapters,
  acpProbeAdapter,
  formatAcpShellError,
  type AcpAdapterId,
  type AcpDiscoveredAdapter,
  type AcpHealthStatus,
  type AcpProbeAdapterResponse,
} from "@/lib/acpClient.ts";
import {
  ACP_ADAPTER_PRESETS,
  isAcpAdapterEnabled,
  loadAcpSettingsConfig,
  parseStaticArgsInput,
  recordAcpProbeResult,
  saveAcpSettingsConfig,
  validateCustomAcpExecutable,
  type AcpCustomAdapterEntry,
  type AcpSettingsConfig,
  type BuiltinAcpAdapterId,
} from "@/lib/acpConfig.ts";
import { emitTopToast } from "@/components/ui/TopCenterToast.tsx";

export interface LocalAcpAgentsSectionProps {
  /** Optional injection overrides for deterministic interaction tests. */
  discoverFn?: () => Promise<AcpDiscoveredAdapter[]>;
  probeFn?: (req: {
    adapterId: AcpAdapterId;
    customExecutable?: string;
    customArgs?: string[];
    timeoutMs?: number;
  }) => Promise<AcpProbeAdapterResponse>;
  forceDesktop?: boolean;
}

function statusDotClass(status: AcpHealthStatus): string {
  switch (status) {
    case "ready":
      return "bg-sp-status-success";
    case "auth_required":
    case "missing_adapter":
      return "bg-sp-status-warning";
    case "error":
      return "bg-sp-status-danger";
    case "not_installed":
    default:
      return "bg-sp-text-disabled";
  }
}

export function LocalAcpAgentsSection({
  discoverFn,
  probeFn,
  forceDesktop = false,
}: LocalAcpAgentsSectionProps = {}) {
  const { t } = useI18n();
  const canInvoke = forceDesktop || isTauriDesktopHost() || Boolean(discoverFn);

  const [config, setConfig] = useState<AcpSettingsConfig>(() => loadAcpSettingsConfig());
  const [discovered, setDiscovered] = useState<AcpDiscoveredAdapter[]>([]);
  const [probeMap, setProbeMap] = useState<Record<string, AcpProbeAdapterResponse>>({});
  const [scanning, setScanning] = useState(false);
  const [probingKey, setProbingKey] = useState<string | null>(null);
  const [expandedKey, setExpandedKey] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const [overrideDrafts, setOverrideDrafts] = useState<Record<string, { exe: string; args: string }>>({});
  const [overrideError, setOverrideError] = useState<Record<string, string | null>>({});

  const [addingCustom, setAddingCustom] = useState(false);
  const [customName, setCustomName] = useState("");
  const [customExe, setCustomExe] = useState("");
  const [customArgs, setCustomArgs] = useState("");
  const [customError, setCustomError] = useState<string | null>(null);

  const runScan = useCallback(async () => {
    if (!canInvoke) return;
    setScanning(true);
    try {
      const list = discoverFn ? await discoverFn() : await acpDiscoverAdapters();
      setDiscovered(Array.isArray(list) ? list : []);
    } catch (err) {
      const message = formatAcpShellError(err, t("settings.acp.statusError"));
      emitTopToast({
        text: t("settings.acp.scanFailed", { error: message }),
        tone: "danger",
      });
    } finally {
      setScanning(false);
    }
  }, [canInvoke, discoverFn, t]);

  useEffect(() => {
    void runScan();
  }, [runScan]);

  const updateConfig = useCallback((next: AcpSettingsConfig) => {
    setConfig(next);
    saveAcpSettingsConfig(next);
  }, []);

  const handleToggleBuiltin = useCallback(
    (adapterId: BuiltinAcpAdapterId) => {
      const currentlyEnabled = isAcpAdapterEnabled(config, adapterId);
      const prev = config.adapters[adapterId];
      updateConfig({
        ...config,
        adapters: {
          ...config.adapters,
          [adapterId]: {
            ...prev,
            enabled: !currentlyEnabled,
          },
        },
      });
    },
    [config, updateConfig],
  );

  const handleProbe = useCallback(
    async (
      key: string,
      adapterId: AcpAdapterId,
      customExecutable?: string,
      customArgs?: string[],
    ) => {
      if (!canInvoke || probingKey !== null) return;
      setProbingKey(key);
      try {
        const req = {
          adapterId,
          ...(customExecutable?.trim() ? { customExecutable: customExecutable.trim() } : {}),
          ...(customArgs && customArgs.length > 0 ? { customArgs } : {}),
          timeoutMs: 12000,
        };
        const res = probeFn ? await probeFn(req) : await acpProbeAdapter(req);
        setProbeMap((prev) => ({ ...prev, [key]: res }));
        recordAcpProbeResult(key, res);
        if (res.status === "ready") {
          emitTopToast({
            text: t("settings.acp.probeSuccessToast", {
              version: res.protocolVersion ?? 1,
              ms: res.latencyMs,
            }),
            tone: "success",
          });
        } else {
          emitTopToast({
            text: res.detail || t("settings.acp.statusAuthRequired"),
            tone: "neutral",
          });
        }
      } catch (err) {
        const message = formatAcpShellError(err, t("settings.acp.statusError"));
        emitTopToast({
          text: t("settings.acp.probeFailedToast", { error: message }),
          tone: "danger",
        });
      } finally {
        setProbingKey(null);
      }
    },
    [canInvoke, probeFn, probingKey, t],
  );

  const handleCopyCommand = useCallback(async (key: string, command: string) => {
    try {
      await navigator.clipboard.writeText(command);
      setCopiedKey(key);
      window.setTimeout(() => {
        setCopiedKey((cur) => (cur === key ? null : cur));
      }, 1800);
    } catch {
      /* Clipboard may be unavailable in headless tests */
    }
  }, []);

  const handleSaveOverride = useCallback(
    (adapterId: BuiltinAcpAdapterId) => {
      const draft = overrideDrafts[adapterId] ?? { exe: "", args: "" };
      const exeTrimmed = draft.exe.trim();
      if (exeTrimmed) {
        const validExe = validateCustomAcpExecutable(exeTrimmed);
        if (!validExe.ok) {
          setOverrideError((prev) => ({
            ...prev,
            [adapterId]:
              validExe.code === "not_absolute"
                ? t("settings.acp.errorNotAbsolute")
                : validExe.code === "invalidTraversal"
                  ? t("settings.acp.errorPathTraversal")
                  : t("settings.acp.errorUnsafePath"),
          }));
          return;
        }
      }
      const parsedArgs = parseStaticArgsInput(draft.args);
      if (!parsedArgs.ok) {
        setOverrideError((prev) => ({
          ...prev,
          [adapterId]: t("settings.acp.errorInvalidArgs"),
        }));
        return;
      }
      setOverrideError((prev) => ({ ...prev, [adapterId]: null }));
      const prevEntry = config.adapters[adapterId];
      updateConfig({
        ...config,
        adapters: {
          ...config.adapters,
          [adapterId]: {
            enabled: prevEntry ? prevEntry.enabled !== false : true,
            ...(exeTrimmed ? { executableOverride: exeTrimmed } : {}),
            ...(parsedArgs.args.length > 0 ? { argsOverride: parsedArgs.args } : {}),
          },
        },
      });
      emitTopToast({ text: t("settings.acp.overrideSaved"), tone: "success" });
    },
    [config, overrideDrafts, t, updateConfig],
  );

  const handleAddCustom = useCallback(() => {
    const nameTrimmed = customName.trim();
    if (!nameTrimmed) {
      setCustomError(t("settings.acp.errorNameRequired"));
      return;
    }
    const exeValid = validateCustomAcpExecutable(customExe);
    if (!exeValid.ok) {
      setCustomError(
        exeValid.code === "empty"
          ? t("settings.acp.errorExeRequired")
          : exeValid.code === "not_absolute"
            ? t("settings.acp.errorNotAbsolute")
            : exeValid.code === "invalidTraversal"
              ? t("settings.acp.errorPathTraversal")
              : t("settings.acp.errorUnsafePath"),
      );
      return;
    }
    const argsValid = parseStaticArgsInput(customArgs);
    if (!argsValid.ok) {
      setCustomError(t("settings.acp.errorInvalidArgs"));
      return;
    }
    const entry: AcpCustomAdapterEntry = {
      id: `custom-${Date.now().toString(36)}`,
      displayName: nameTrimmed,
      executable: exeValid.normalized,
      args: argsValid.args,
      enabled: true,
    };
    updateConfig({
      ...config,
      customAdapters: [...config.customAdapters, entry],
    });
    setCustomName("");
    setCustomExe("");
    setCustomArgs("");
    setCustomError(null);
    setAddingCustom(false);
    emitTopToast({ text: t("settings.acp.customAdded"), tone: "success" });
  }, [config, customArgs, customExe, customName, t, updateConfig]);

  const handleToggleCustom = useCallback(
    (customId: string) => {
      updateConfig({
        ...config,
        customAdapters: config.customAdapters.map((item) =>
          item.id === customId ? { ...item, enabled: !item.enabled } : item,
        ),
      });
    },
    [config, updateConfig],
  );

  const handleDeleteCustom = useCallback(
    (customId: string) => {
      updateConfig({
        ...config,
        customAdapters: config.customAdapters.filter((item) => item.id !== customId),
      });
    },
    [config, updateConfig],
  );

  const renderStatusText = (
    status: AcpHealthStatus,
    probe: AcpProbeAdapterResponse | undefined,
    found: AcpDiscoveredAdapter | undefined,
  ): string => {
    if (status === "ready") {
      if (probe?.protocolVersion !== undefined) {
        return t("settings.acp.statusReadyDetail", {
          version: probe.protocolVersion,
          ms: probe.latencyMs,
        });
      }
      return t("settings.acp.statusReady");
    }
    if (status === "auth_required") {
      return probe?.detail || found?.detail || t("settings.acp.statusAuthRequired");
    }
    if (status === "missing_adapter") {
      return t("settings.acp.statusMissingAdapter");
    }
    if (status === "error") {
      return probe?.detail || found?.detail || t("settings.acp.statusError");
    }
    return t("settings.acp.statusNotInstalled");
  };

  return (
    <div className="eo-settings-section" data-testid="local-acp-agents-section">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <h3 className="text-[13px] font-semibold text-sp-text-secondary">
            {t("settings.acp.sectionTitle")}
          </h3>
          <p className="text-xs text-sp-text-muted">
            {t("settings.acp.sectionDescription")}
          </p>
        </div>
        <button
          type="button"
          data-testid="acp-rescan-btn"
          disabled={!canInvoke || scanning}
          aria-busy={scanning}
          onClick={() => void runScan()}
          className="eo-settings-btn-secondary disabled:opacity-50"
        >
          <RefreshCw className={cn("h-3 w-3 shrink-0", scanning && "animate-spin")} />
          <span>{scanning ? t("settings.acp.scanning") : t("settings.acp.rescan")}</span>
        </button>
      </div>

      <div className="eo-settings-card">
        <div className="eo-settings-card-content">
          {ACP_ADAPTER_PRESETS.map((preset) => {
            const found = discovered.find((d) => d.adapterId === preset.id);
            const probe = probeMap[preset.id];
            const entry = config.adapters[preset.id];
            const enabled = isAcpAdapterEnabled(config, preset.id);
            const effectiveStatus: AcpHealthStatus =
              probe?.status ??
              found?.status ??
              (entry?.executableOverride ? "auth_required" : "not_installed");
            const isExpanded = expandedKey === preset.id;
            const isProbing = probingKey === preset.id;
            const draft = overrideDrafts[preset.id] ?? {
              exe: entry?.executableOverride ?? "",
              args: (entry?.argsOverride ?? []).join(" "),
            };
            const resolvedPath =
              entry?.executableOverride || probe?.resolvedExecutable || found?.executable;
            const showInstallCmd =
              effectiveStatus === "missing_adapter" || effectiveStatus === "not_installed";

            return (
              <div
                key={preset.id}
                data-testid={`acp-adapter-row-${preset.id}`}
                className="eo-settings-card-row border-b border-sp-divider last:border-b-0"
              >
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="flex min-w-0 flex-1 items-start gap-3">
                    <span
                      data-testid={`acp-status-dot-${preset.id}`}
                      data-status={effectiveStatus}
                      className={cn(
                        "mt-2 h-2 w-2 shrink-0 rounded-full",
                        statusDotClass(effectiveStatus),
                      )}
                    />
                    <div className="flex min-w-0 flex-1 flex-col gap-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <Terminal className="h-3 w-3 shrink-0 text-sp-text-muted" />
                        <span className="text-[14px] font-normal text-sp-text">
                          {preset.displayName}
                        </span>
                        {entry?.executableOverride && (
                          <span className="eo-settings-badge">
                            {t("settings.acp.customPathBadge")}
                          </span>
                        )}
                      </div>
                      <div className="text-xs text-sp-text-secondary break-words">
                        {renderStatusText(effectiveStatus, probe, found)}
                      </div>
                      {showInstallCmd && (
                        <div className="flex flex-wrap items-center gap-2 pt-1">
                          <code className="rounded-sp-sm border border-sp-line bg-sp-surface-muted px-2 py-1 font-mono text-xs text-sp-text">
                            {preset.installCommand}
                          </code>
                          <button
                            type="button"
                            data-testid={`acp-copy-cmd-${preset.id}`}
                            onClick={() => void handleCopyCommand(preset.id, preset.installCommand)}
                            className="eo-settings-btn-secondary h-7 px-2"
                          >
                            {copiedKey === preset.id ? (
                              <Check className="h-3 w-3 shrink-0 text-sp-success-text" />
                            ) : (
                              <Copy className="h-3 w-3 shrink-0" />
                            )}
                            <span>
                              {copiedKey === preset.id
                                ? t("settings.acp.copied")
                                : t("settings.acp.copyInstall")}
                            </span>
                          </button>
                        </div>
                      )}
                    </div>
                  </div>

                  <div className="flex shrink-0 items-center gap-2">
                    <button
                      type="button"
                      data-testid={`acp-probe-btn-${preset.id}`}
                      disabled={
                        !canInvoke ||
                        isProbing ||
                        ((effectiveStatus === "not_installed" ||
                          effectiveStatus === "missing_adapter" ||
                          (effectiveStatus as string) === "missing_cli") &&
                          !entry?.executableOverride)
                      }
                      title={
                        (effectiveStatus === "not_installed" ||
                          effectiveStatus === "missing_adapter" ||
                          (effectiveStatus as string) === "missing_cli") &&
                        !entry?.executableOverride
                          ? effectiveStatus === "missing_adapter"
                            ? t("settings.acp.statusMissingAdapter")
                            : t("settings.acp.statusNotInstalled")
                          : undefined
                      }
                      onClick={() =>
                        void handleProbe(
                          preset.id,
                          preset.id,
                          entry?.executableOverride,
                          entry?.argsOverride,
                        )
                      }
                      className="eo-settings-btn-secondary disabled:opacity-50"
                    >
                      {isProbing ? (
                        <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
                      ) : (
                        <Activity className="h-3 w-3 shrink-0" />
                      )}
                      <span>
                        {isProbing ? t("settings.acp.probing") : t("settings.acp.testHandshake")}
                      </span>
                    </button>

                    <button
                      type="button"
                      role="switch"
                      aria-checked={enabled}
                      aria-label={preset.displayName}
                      data-testid={`acp-toggle-${preset.id}`}
                      onClick={() => handleToggleBuiltin(preset.id)}
                      className={cn(
                        "inline-flex h-8 min-w-[52px] cursor-pointer items-center justify-center rounded-sp-sm border px-2 text-[13px] transition-colors",
                        enabled
                          ? "border-sp-line bg-sp-surface-muted font-semibold text-sp-text"
                          : "border-sp-line bg-sp-card text-sp-text-muted",
                      )}
                    >
                      {enabled ? t("settings.acp.enabled") : t("settings.acp.disabled")}
                    </button>

                    <button
                      type="button"
                      data-testid={`acp-expand-${preset.id}`}
                      aria-expanded={isExpanded}
                      aria-label={t("settings.acp.pathOverrideLabel")}
                      onClick={() => {
                        if (!isExpanded && !overrideDrafts[preset.id]) {
                          setOverrideDrafts((prev) => ({
                            ...prev,
                            [preset.id]: {
                              exe: entry?.executableOverride ?? "",
                              args: (entry?.argsOverride ?? []).join(" "),
                            },
                          }));
                        }
                        setExpandedKey(isExpanded ? null : preset.id);
                      }}
                      className="eo-settings-btn-secondary px-2"
                    >
                      {isExpanded ? (
                        <ChevronUp className="h-3 w-3 shrink-0" />
                      ) : (
                        <ChevronDown className="h-3 w-3 shrink-0" />
                      )}
                    </button>
                  </div>
                </div>

                {isExpanded && (
                  <div
                    data-testid={`acp-override-panel-${preset.id}`}
                    className="space-y-3 rounded-sp-sm border border-sp-line bg-sp-surface-muted p-3"
                  >
                    {resolvedPath && (
                      <div className="flex flex-col gap-1">
                        <span className="text-xs text-sp-text-muted">
                          {t("settings.acp.resolvedPathLabel")}
                        </span>
                        <code className="break-all font-mono text-xs text-sp-text">
                          {resolvedPath}
                        </code>
                      </div>
                    )}
                    <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                      <div className="flex flex-col gap-1">
                        <label
                          htmlFor={`acp-exe-${preset.id}`}
                          className="text-[13px] text-sp-text-secondary"
                        >
                          {t("settings.acp.pathOverrideLabel")}
                        </label>
                        <input
                          id={`acp-exe-${preset.id}`}
                          data-testid={`acp-override-input-${preset.id}`}
                          type="text"
                          value={draft.exe}
                          onChange={(e) =>
                            setOverrideDrafts((prev) => ({
                              ...prev,
                              [preset.id]: { ...draft, exe: e.target.value },
                            }))
                          }
                          placeholder={t("settings.acp.pathOverridePlaceholder")}
                          className="eo-settings-control-input font-mono"
                        />
                      </div>
                      <div className="flex flex-col gap-1">
                        <label
                          htmlFor={`acp-args-${preset.id}`}
                          className="text-[13px] text-sp-text-secondary"
                        >
                          {t("settings.acp.argsLabel")}
                        </label>
                        <input
                          id={`acp-args-${preset.id}`}
                          type="text"
                          value={draft.args}
                          onChange={(e) =>
                            setOverrideDrafts((prev) => ({
                              ...prev,
                              [preset.id]: { ...draft, args: e.target.value },
                            }))
                          }
                          placeholder={t("settings.acp.argsPlaceholder")}
                          className="eo-settings-control-input font-mono"
                        />
                      </div>
                    </div>
                    {overrideError[preset.id] && (
                      <p className="text-xs text-sp-danger-text" role="alert">
                        {overrideError[preset.id]}
                      </p>
                    )}
                    <div className="flex items-center justify-end gap-2">
                      <button
                        type="button"
                        data-testid={`acp-save-override-${preset.id}`}
                        onClick={() => handleSaveOverride(preset.id)}
                        className="eo-settings-btn-primary"
                      >
                        <Check className="h-3 w-3 shrink-0" />
                        <span>{t("settings.acp.saveOverride")}</span>
                      </button>
                    </div>
                  </div>
                )}
              </div>
            );
          })}

          {config.customAdapters.map((custom) => {
            const key = `custom:${custom.id}`;
            const probe = probeMap[key];
            const isProbing = probingKey === key;
            const status: AcpHealthStatus = probe?.status ?? "auth_required";
            return (
              <div
                key={key}
                data-testid={`acp-custom-row-${custom.id}`}
                className="eo-settings-card-row border-b border-sp-divider last:border-b-0"
              >
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="flex min-w-0 flex-1 items-start gap-3">
                    <span
                      data-status={status}
                      className={cn(
                        "mt-2 h-2 w-2 shrink-0 rounded-full",
                        statusDotClass(status),
                      )}
                    />
                    <div className="flex min-w-0 flex-1 flex-col gap-1">
                      <div className="flex items-center gap-2">
                        <span className="text-[14px] font-normal text-sp-text">
                          {custom.displayName}
                        </span>
                        <span className="eo-settings-badge">
                          {t("settings.acp.customBadge")}
                        </span>
                      </div>
                      <code className="break-all font-mono text-xs text-sp-text-secondary">
                        {custom.executable}
                        {custom.args.length > 0 ? ` ${custom.args.join(" ")}` : ""}
                      </code>
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-2">
                    <button
                      type="button"
                      disabled={!canInvoke || isProbing}
                      onClick={() =>
                        void handleProbe(key, "custom", custom.executable, custom.args)
                      }
                      className="eo-settings-btn-secondary disabled:opacity-50"
                    >
                      {isProbing ? (
                        <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
                      ) : (
                        <Activity className="h-3 w-3 shrink-0" />
                      )}
                      <span>{t("settings.acp.testHandshake")}</span>
                    </button>
                    <button
                      type="button"
                      role="switch"
                      aria-checked={custom.enabled}
                      onClick={() => handleToggleCustom(custom.id)}
                      className={cn(
                        "inline-flex h-8 min-w-[52px] cursor-pointer items-center justify-center rounded-sp-sm border px-2 text-[13px]",
                        custom.enabled
                          ? "border-sp-line bg-sp-surface-muted font-semibold text-sp-text"
                          : "border-sp-line bg-sp-card text-sp-text-muted",
                      )}
                    >
                      {custom.enabled ? t("settings.acp.enabled") : t("settings.acp.disabled")}
                    </button>
                    <button
                      type="button"
                      data-testid={`acp-delete-custom-${custom.id}`}
                      aria-label={t("settings.acp.removeCustom")}
                      onClick={() => handleDeleteCustom(custom.id)}
                      className="eo-settings-btn-secondary px-2 text-sp-danger-text"
                    >
                      <Trash2 className="h-3 w-3 shrink-0" />
                    </button>
                  </div>
                </div>
              </div>
            );
          })}

          <div className="eo-settings-card-row eo-settings-card-row-static">
            {!addingCustom ? (
              <div className="flex items-center justify-between gap-2">
                <button
                  type="button"
                  data-testid="acp-add-custom-toggle"
                  onClick={() => setAddingCustom(true)}
                  className="eo-settings-btn-secondary"
                >
                  <Plus className="h-3 w-3 shrink-0" />
                  <span>{t("settings.acp.addCustom")}</span>
                </button>
                <span className="text-xs text-sp-text-muted">
                  {t("settings.acp.securityNote")}
                </span>
              </div>
            ) : (
              <div
                data-testid="acp-add-custom-form"
                className="space-y-3 rounded-sp-sm border border-sp-line bg-sp-surface-muted p-3"
              >
                <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
                  <div className="flex flex-col gap-1">
                    <label
                      htmlFor="acp-custom-name"
                      className="text-[13px] text-sp-text-secondary"
                    >
                      {t("settings.acp.customNameLabel")}
                    </label>
                    <input
                      id="acp-custom-name"
                      data-testid="acp-custom-name-input"
                      type="text"
                      value={customName}
                      onChange={(e) => setCustomName(e.target.value)}
                      placeholder={t("settings.acp.customNamePlaceholder")}
                      className="eo-settings-control-input"
                    />
                  </div>
                  <div className="flex flex-col gap-1 md:col-span-2">
                    <label
                      htmlFor="acp-custom-exe"
                      className="text-[13px] text-sp-text-secondary"
                    >
                      {t("settings.acp.customExeLabel")}
                    </label>
                    <input
                      id="acp-custom-exe"
                      data-testid="acp-custom-exe-input"
                      type="text"
                      value={customExe}
                      onChange={(e) => setCustomExe(e.target.value)}
                      placeholder={t("settings.acp.pathOverridePlaceholder")}
                      className="eo-settings-control-input font-mono"
                    />
                  </div>
                </div>
                <div className="flex flex-col gap-1">
                  <label
                    htmlFor="acp-custom-args"
                    className="text-[13px] text-sp-text-secondary"
                  >
                    {t("settings.acp.argsLabel")}
                  </label>
                  <input
                    id="acp-custom-args"
                    data-testid="acp-custom-args-input"
                    type="text"
                    value={customArgs}
                    onChange={(e) => setCustomArgs(e.target.value)}
                    placeholder={t("settings.acp.argsPlaceholder")}
                    className="eo-settings-control-input font-mono"
                  />
                </div>
                {customError && (
                  <p className="text-xs text-sp-danger-text" role="alert">
                    {customError}
                  </p>
                )}
                <div className="flex items-center justify-end gap-2">
                  <button
                    type="button"
                    onClick={() => {
                      setAddingCustom(false);
                      setCustomError(null);
                    }}
                    className="eo-settings-btn-secondary"
                  >
                    {t("settings.acp.cancel")}
                  </button>
                  <button
                    type="button"
                    data-testid="acp-custom-save-btn"
                    onClick={handleAddCustom}
                    className="eo-settings-btn-primary"
                  >
                    <Check className="h-3 w-3 shrink-0" />
                    <span>{t("settings.acp.saveCustom")}</span>
                  </button>
                </div>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
