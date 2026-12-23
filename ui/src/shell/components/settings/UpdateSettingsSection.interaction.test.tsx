import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../../test-utils/workbenchDesktopBridge";
import { I18nProvider } from "../../../i18n";
import { UpdateSettingsSection } from "./UpdateSettingsSection";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
});

test("UpdateSettingsSection displays embedded baseline, refreshes catalog overlay, and surfaces release notice", async () => {
  let refreshCalls = 0;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getControlPlaneStatus: async () => ({
        source: "embedded",
        applied_revision: 0,
        last_checked_at: null,
        last_updated_at: null,
        source_host: null,
        last_http_status: null,
        last_error_code: null,
        refresh_hint_seconds: 28800,
        release_notice: null,
      }),
      refreshControlPlane: async () => {
        refreshCalls += 1;
        return {
          outcome: "updated",
          error_code: null,
          status: {
            source: "remote",
            applied_revision: 2026122301,
            last_checked_at: "2026-12-23T01:00:00Z",
            last_updated_at: "2026-12-23T01:00:00Z",
            source_host: "api.eostage.org",
            last_http_status: 200,
            last_error_code: null,
            refresh_hint_seconds: 28800,
            release_notice: {
              channel: "stable",
              latest_version: "0.1.4",
              recommended_version: "0.1.4",
              min_supported_version: "0.1.2",
              published_at: "2026-12-23T00:00:00Z",
              severity: "info",
              summary_en: "NISAR Validated L-band support added.",
              summary_zh_cn: "新增 NISAR 正式版 L 波段支持。",
              summary_ja: "NISAR Validated L バンドに対応しました。",
              github_releases_url: "https://github.com/hhanmj/EOStage/releases/latest",
              cn_mirror_url: "https://assets.eostage.org/releases/stable/download.html",
              release_manifest_url:
                "https://assets.eostage.org/releases/stable/release-manifest.v1.json",
            },
          },
        };
      },
    },
  });

  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <UpdateSettingsSection />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.getByTestId("settings-catalog-revision-badge").textContent?.includes("内置基线"));
  });

  fireEvent.click(view.getByTestId("settings-refresh-catalog-btn"));

  await waitFor(() => {
    assert.equal(refreshCalls, 1);
    assert.ok(
      view.getByTestId("settings-catalog-revision-badge").textContent?.includes("r2026122301"),
    );
    assert.ok(view.queryByTestId("settings-release-notice-row") !== null);
    assert.ok(
      view.getByTestId("settings-release-notice-row").textContent?.includes("0.1.4"),
    );
    assert.ok(
      view
        .getByTestId("settings-release-notice-row")
        .textContent?.includes("新增 NISAR 正式版 L 波段支持。"),
    );
  });
});
