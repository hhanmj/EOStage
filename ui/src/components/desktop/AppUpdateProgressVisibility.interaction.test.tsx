import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, render } from "../../test-utils/render-harness";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import { I18nProvider } from "@/i18n";
import { DesktopTitlebar } from "./DesktopTitlebar";
import { AppUpdateDialog } from "./AppUpdateDialog";
import type {
  AppUpdateCheckResultView,
  AppUpdateDownloadProgress,
} from "@/shell/api/appUpdateUi";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  window.localStorage.clear();
});

function sampleUpdate(overrides: Partial<AppUpdateCheckResultView> = {}): AppUpdateCheckResultView {
  return {
    current_version: "0.1.3",
    latest_version: "v0.1.4",
    has_update: true,
    release_url: "https://github.com/hhanmj/EOStage/releases/tag/v0.1.4",
    release_notes: "## 问题修复\n- 更新进度显示修复\n",
    published_at: "2026-12-20T08:00:00Z",
    installer_asset_name: "EOStage_0.1.4_aarch64.dmg",
    installer_download_url:
      "https://github.com/hhanmj/EOStage/releases/download/v0.1.4/EOStage_0.1.4_aarch64.dmg",
    installer_sha256: "a".repeat(64),
    installer_size_bytes: 20_200_000,
    install_strategy: "macos_installer",
    checked_at: "2026-12-20T08:05:00Z",
    status: "update_available",
    message_zh: "发现新版本 v0.1.4（当前 0.1.3），可下载安装。",
    ...overrides,
  };
}

function downloadingProgress(
  overrides: Partial<AppUpdateDownloadProgress> = {}
): AppUpdateDownloadProgress {
  return {
    version: "0.1.4",
    phase: "downloading",
    mirror: "gitcode",
    downloaded_bytes: 5_800_000,
    total_bytes: 20_200_000,
    speed_bytes_per_sec: 3_100_000,
    ...overrides,
  };
}

// A truncating element anywhere between the metric and its container can silently hide the
// live transfer rate; assert none of them clip content instead of inspecting CSS at runtime.
function assertVisibleWithoutTruncation(el: Element | null, containerTestId: string) {
  assert.ok(el, `expected element inside ${containerTestId}`);
  let node: Element | null = el;
  while (node) {
    const className = node.getAttribute("class") ?? "";
    assert.ok(
      !className.includes("truncate"),
      `unexpected truncating class on ${node.getAttribute("data-testid") ?? node.tagName}: ${className}`
    );
    if (node.getAttribute("data-testid") === containerTestId) break;
    node = node.parentElement;
  }
}

test("Update dialog shows the live transfer rate without truncating it while the titlebar pill keeps a short label", () => {
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge(base);

  const update = sampleUpdate();
  const progress = downloadingProgress();

  const view = render(
    <I18nProvider>
      <DesktopTitlebar
        availableUpdate={update}
        updateInstallBusy={true}
        updateDownloadProgress={progress}
        onOpenUpdateDialog={() => {}}
      />
      <AppUpdateDialog
        open={true}
        update={update}
        downloading={true}
        downloadingVersion="0.1.4"
        downloadProgress={progress}
        onStartDownload={() => {}}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>
  );

  // Dialog: percentage/size summary and the transfer rate are separate elements on a full-width row.
  const dialogPrimary = view.getByTestId("update-dialog-progress-text");
  assert.ok(dialogPrimary.textContent?.includes("29%"));
  assert.ok(dialogPrimary.textContent?.includes("5.5 MB"));
  const dialogSpeed = view.getByTestId("update-dialog-progress-speed");
  assert.ok(dialogSpeed.textContent?.includes("3.0 MB/s"));
  assertVisibleWithoutTruncation(dialogSpeed, "update-dialog-progress");
  assertVisibleWithoutTruncation(dialogPrimary, "update-dialog-progress");

  // Titlebar pill: short status label only (the owner asked for the original pill width back),
  // with the live rate and mirror source available on hover.
  const pill = view.getByTestId("titlebar-update-pill");
  assert.equal(pill.textContent?.trim(), "下载更新 29%");
  assert.ok(!pill.textContent?.includes("MB/s"), "the pill must not display the transfer rate");
  assert.equal(view.queryByTestId("titlebar-update-pill-speed"), null);
  assertVisibleWithoutTruncation(pill, "titlebar-update-pill");

  // The pill tooltip carries the same numbers as the dialog plus the mirror source.
  assert.equal(view.getByTestId("update-dialog-mirror-badge").textContent, "GitCode 国内镜像");
  const pillTooltip = pill.getAttribute("title") ?? "";
  assert.equal(pillTooltip, "正在下载 5.5 MB / 19.3 MB (29%) · 3.0 MB/s · GitCode 国内镜像");
  assert.ok(pillTooltip.includes(dialogSpeed.textContent?.replace(/^·\s*/, "") ?? "\u0000"));
  assert.ok(pillTooltip.includes("29%"));
  view.unmount();
});

test("Non-downloading update phases keep their phase label and drop the stale transfer rate", () => {
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge(base);

  const update = sampleUpdate();
  const verifying: AppUpdateDownloadProgress = {
    version: "0.1.4",
    phase: "verifying",
    mirror: "gitcode",
    downloaded_bytes: 20_200_000,
    total_bytes: 20_200_000,
    speed_bytes_per_sec: 3_100_000,
  };

  const view = render(
    <I18nProvider>
      <DesktopTitlebar
        availableUpdate={update}
        updateInstallBusy={true}
        updateDownloadProgress={verifying}
        onOpenUpdateDialog={() => {}}
      />
      <AppUpdateDialog
        open={true}
        update={update}
        downloading={true}
        downloadingVersion="0.1.4"
        downloadProgress={verifying}
        onStartDownload={() => {}}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>
  );

  const pill = view.getByTestId("titlebar-update-pill");
  assert.ok(pill.textContent?.includes("校验中"));
  assert.equal(view.queryByTestId("titlebar-update-pill-speed"), null);
  assert.ok(view.getByTestId("update-dialog-progress-text").textContent?.includes("SHA-256"));
  assert.equal(view.queryByTestId("update-dialog-progress-speed"), null);
  const pillTooltip = pill.getAttribute("title") ?? "";
  assert.equal(pillTooltip, "正在校验 SHA-256… · GitCode 国内镜像");
  view.unmount();
});