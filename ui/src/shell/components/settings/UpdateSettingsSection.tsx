import React, { useEffect, useState } from "react";
import { useI18n } from "@/i18n";
import {
  readAutoCheckEnabled,
  readAutoUpdateEnabled,
  subscribeAutoUpdatePreferenceChanged,
  writeAutoCheckEnabled,
  writeAutoUpdateEnabled,
} from "@/shell/api/appUpdateUi";

export function UpdateSettingsSection() {
  const { t } = useI18n();
  const [autoCheckEnabled, setAutoCheckEnabled] = useState<boolean>(() =>
    readAutoCheckEnabled(),
  );
  const [autoUpdateEnabled, setAutoUpdateEnabled] = useState<boolean>(() =>
    readAutoUpdateEnabled(),
  );

  useEffect(() => {
    setAutoCheckEnabled(readAutoCheckEnabled());
    setAutoUpdateEnabled(readAutoUpdateEnabled());
    return subscribeAutoUpdatePreferenceChanged(() => {
      setAutoCheckEnabled(readAutoCheckEnabled());
      setAutoUpdateEnabled(readAutoUpdateEnabled());
    });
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
        </div>
      </div>
    </div>
  );
}
