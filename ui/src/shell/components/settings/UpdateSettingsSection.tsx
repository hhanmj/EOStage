import React, { useEffect, useState } from "react";
import { ExternalLink, Loader2, RefreshCw } from "lucide-react";
import { useI18n } from "@/i18n";
import {
  getControlPlaneStatus,
  openExternalUrl,
  refreshControlPlane,
  type ControlPlaneStatusView,
} from "@/lib/bridge";
import {
  readAutoCheckEnabled,
  readAutoUpdateEnabled,
  subscribeAutoUpdatePreferenceChanged,
  writeAutoCheckEnabled,
  writeAutoUpdateEnabled,
} from "@/shell/api/appUpdateUi";

function formatCheckedTime(raw: string | null, locale: string): string | null {
  if (!raw) return null;
  const parsed = new Date(raw);
  if (Number.isNaN(parsed.getTime())) return raw;
  try {
    return parsed.toLocaleString(locale, {
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
    });
  } catch {
    return raw;
  }
}

export function UpdateSettingsSection() {
  const { t, locale } = useI18n();
  const [autoCheckEnabled, setAutoCheckEnabled] = useState<boolean>(() =>
    readAutoCheckEnabled(),
  );
  const [autoUpdateEnabled, setAutoUpdateEnabled] = useState<boolean>(() =>
    readAutoUpdateEnabled(),
  );
  const [catalogStatus, setCatalogStatus] = useState<ControlPlaneStatusView | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [outcomeMessage, setOutcomeMessage] = useState<string | null>(null);

  useEffect(() => {
    setAutoCheckEnabled(readAutoCheckEnabled());
    setAutoUpdateEnabled(readAutoUpdateEnabled());
    return subscribeAutoUpdatePreferenceChanged(() => {
      setAutoCheckEnabled(readAutoCheckEnabled());
      setAutoUpdateEnabled(readAutoUpdateEnabled());
    });
  }, []);

  useEffect(() => {
    let active = true;
    void getControlPlaneStatus()
      .then((status) => {
        if (active && status) {
          setCatalogStatus(status);
        }
      })
      .catch(() => {});

    let unlisten: (() => void) | undefined;
    if (typeof window !== "undefined") {
      const tauriEvent = (window as unknown as {
        __TAURI__?: {
          event?: {
            listen?: (
              event: string,
              handler: () => void,
            ) => Promise<() => void>;
          };
        };
      }).__TAURI__?.event?.listen;
      if (typeof tauriEvent === "function") {
        void tauriEvent("eostage:control-plane-updated", () => {
          void getControlPlaneStatus()
            .then((next) => {
              if (active && next) {
                setCatalogStatus(next);
              }
            })
            .catch(() => {});
        })
          .then((fn) => {
            if (active) {
              unlisten = fn;
            } else {
              fn();
            }
          })
          .catch(() => {});
      }
    }

    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  const handleToggleAutoCheck = () => {
    const next = !autoCheckEnabled;
    setAutoCheckEnabled(next);
    writeAutoCheckEnabled(next);
  };

  const handleToggleAutoDownload = () => {
    const next = !autoUpdateEnabled;
    setAutoUpdateEnabled(next);
    writeAutoUpdateEnabled(next);
  };

  const handleRefreshCatalog = async () => {
    if (refreshing) return;
    setRefreshing(true);
    setOutcomeMessage(null);
    try {
      const res = await refreshControlPlane();
      if (!res) {
        setOutcomeMessage(t("settings.updates.catalogOutcomeFallback"));
        return;
      }
      setCatalogStatus(res.status);
      if (res.outcome === "updated") {
        setOutcomeMessage(
          t("settings.updates.catalogOutcomeUpdated", {
            revision: String(res.status.applied_revision),
          }),
        );
      } else if (res.outcome === "not_modified") {
        setOutcomeMessage(t("settings.updates.catalogOutcomeNotModified"));
      } else if (res.outcome === "debounced") {
        setOutcomeMessage(t("settings.updates.catalogOutcomeDebounced"));
      } else {
        setOutcomeMessage(t("settings.updates.catalogOutcomeFallback"));
      }
    } catch {
      setOutcomeMessage(t("settings.updates.catalogOutcomeFallback"));
    } finally {
      setRefreshing(false);
    }
  };

  const appliedRevision = catalogStatus?.applied_revision ?? 0;
  const formattedLastChecked = formatCheckedTime(
    catalogStatus?.last_checked_at ?? null,
    locale,
  );
  const releaseNotice = catalogStatus?.release_notice ?? null;
  const noticeSummary =
    releaseNotice == null
      ? null
      : locale === "zh-CN"
        ? releaseNotice.summary_zh_cn ?? releaseNotice.summary_en
        : locale === "ja"
          ? releaseNotice.summary_ja ?? releaseNotice.summary_en
          : releaseNotice.summary_en ?? releaseNotice.summary_zh_cn;

  return (
    <div className="eo-settings-section" data-testid="update-settings-section">
      <h3 className="text-[13px] font-semibold text-sp-text-secondary">
        {t("settings.updates.title")}
      </h3>

      <div className="eo-settings-card">
        <div className="eo-settings-card-content">
          <div className="eo-settings-card-row">
            <div className="flex items-center justify-between gap-4">
              <div className="flex min-w-0 flex-1 flex-col gap-1">
                <h4 className="text-[14px] font-normal text-sp-text">
                  {t("settings.updates.autoCheckTitle")}
                </h4>
                <div className="text-[12.5px] text-sp-text-secondary">
                  {t("settings.updates.autoCheckDescription")}
                </div>
              </div>
              <button
                type="button"
                role="switch"
                data-testid="settings-auto-check-updates-switch"
                aria-checked={autoCheckEnabled}
                aria-label={t("settings.updates.autoCheckTitle")}
                onClick={handleToggleAutoCheck}
                className="eo-settings-switch shrink-0 cursor-pointer"
              >
                <span className="eo-settings-switch-thumb" />
              </button>
            </div>
          </div>

          <div className="eo-settings-card-row">
            <div className="flex items-center justify-between gap-4">
              <div className="flex min-w-0 flex-1 flex-col gap-1">
                <h4 className="text-[14px] font-normal text-sp-text">
                  {t("settings.updates.autoDownloadTitle")}
                </h4>
                <div className="text-[12.5px] text-sp-text-secondary">
                  {t("settings.updates.autoDownloadDescription")}
                </div>
              </div>
              <button
                type="button"
                role="switch"
                data-testid="settings-auto-update-switch"
                aria-checked={autoUpdateEnabled}
                aria-label={t("settings.updates.autoDownloadTitle")}
                onClick={handleToggleAutoDownload}
                className="eo-settings-switch shrink-0 cursor-pointer"
              >
                <span className="eo-settings-switch-thumb" />
              </button>
            </div>
          </div>

          <div className="eo-settings-card-row" data-testid="settings-catalog-overlay-row">
            <div className="flex items-start justify-between gap-4">
              <div className="flex min-w-0 flex-1 flex-col gap-1">
                <div className="flex flex-wrap items-center gap-2">
                  <h4 className="text-[14px] font-normal text-sp-text">
                    {t("settings.updates.catalogTitle")}
                  </h4>
                  <span
                    data-testid="settings-catalog-revision-badge"
                    className="eo-settings-badge font-mono tabular-nums"
                  >
                    {appliedRevision > 0
                      ? t("settings.updates.catalogRevisionBadge", {
                          revision: String(appliedRevision),
                        })
                      : t("settings.updates.catalogEmbeddedBadge")}
                  </span>
                </div>
                <div className="text-[12.5px] text-sp-text-secondary">
                  {t("settings.updates.catalogDescription")}
                </div>
                <div
                  data-testid="settings-catalog-last-checked"
                  className="text-xs text-sp-text-muted"
                >
                  {formattedLastChecked
                    ? t("settings.updates.catalogLastChecked", {
                        time: formattedLastChecked,
                      })
                    : t("settings.updates.catalogNeverChecked")}
                </div>
                {outcomeMessage && (
                  <div
                    role="status"
                    data-testid="settings-catalog-outcome"
                    className="text-xs text-sp-text-secondary"
                  >
                    {outcomeMessage}
                  </div>
                )}
              </div>
              <button
                type="button"
                data-testid="settings-refresh-catalog-btn"
                disabled={refreshing}
                onClick={() => void handleRefreshCatalog()}
                className="eo-settings-btn-secondary shrink-0 disabled:opacity-50"
              >
                {refreshing ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <RefreshCw className="h-3.5 w-3.5" />
                )}
                <span>
                  {refreshing
                    ? t("settings.updates.catalogRefreshing")
                    : t("settings.updates.catalogRefreshBtn")}
                </span>
              </button>
            </div>
          </div>

          {releaseNotice && (
            <div
              className="eo-settings-card-row"
              data-testid="settings-release-notice-row"
            >
              <div className="flex flex-wrap items-start justify-between gap-3">
                <div className="flex min-w-0 flex-1 flex-col gap-1">
                  <div className="text-[13px] font-medium text-sp-text">
                    {t("settings.updates.catalogNoticeTitle", {
                      version: releaseNotice.latest_version,
                    })}
                  </div>
                  {noticeSummary && (
                    <div className="text-xs text-sp-text-secondary">
                      {noticeSummary}
                    </div>
                  )}
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  {releaseNotice.github_releases_url && (
                    <button
                      type="button"
                      data-testid="settings-release-notice-github-btn"
                      onClick={() =>
                        void openExternalUrl(releaseNotice.github_releases_url!)
                      }
                      className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap"
                    >
                      <span>{t("settings.updates.catalogNoticeGithub")}</span>
                      <ExternalLink className="h-3 w-3 shrink-0" />
                    </button>
                  )}
                  {releaseNotice.cn_mirror_url && (
                    <button
                      type="button"
                      data-testid="settings-release-notice-mirror-btn"
                      onClick={() =>
                        void openExternalUrl(releaseNotice.cn_mirror_url!)
                      }
                      className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap"
                    >
                      <span>{t("settings.updates.catalogNoticeMirror")}</span>
                      <ExternalLink className="h-3 w-3 shrink-0" />
                    </button>
                  )}
                </div>
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
