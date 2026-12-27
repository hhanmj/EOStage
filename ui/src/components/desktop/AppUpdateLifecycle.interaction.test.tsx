import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs from "node:fs";
import { registerHooks } from "node:module";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import React, { act } from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, setCurrentLocale } from "@/i18n";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import { NotificationPopover } from "./NotificationPopover";
import {
  type AppUpdateCheckResultView,
  UPDATE_AUTO_CHECK_STORAGE_KEY,
  UPDATE_AUTO_INSTALL_STORAGE_KEY,
  UPDATE_CHECK_COOLDOWN_MS,
  UPDATE_CHECK_ERROR_BACKOFF_BASE_MS,
  UPDATE_CHECK_ERROR_BACKOFF_MAX_MS,
  UPDATE_CHECK_STARTUP_DELAY_MS,
  UPDATE_LAST_CHECK_AT_STORAGE_KEY,
  computeNextUpdateCheckDelayMs,
  formatUpdateProgressReadout,
  readAutoCheckEnabled,
  readAutoUpdateEnabled,
  readLastUpdateCheckAt,
  shouldAcceptUpdateProgressEvent,
  shouldRecordUpdateCheckCooldown,
  shouldRunPeriodicUpdateCheck,
  writeLastUpdateCheckAt,
} from "@/shell/api/appUpdateUi";

function sampleUpdate(
  overrides: Partial<AppUpdateCheckResultView> = {},
): AppUpdateCheckResultView {
  return {
    current_version: "0.1.4",
    latest_version: "v0.2.0",
    has_update: true,
    release_url: "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
    release_notes: "## 新功能\n- 支持自动检查更新与通知中心提醒\n",
    published_at: "2026-12-01T08:00:00Z",
    installer_asset_name: "EOStage_0.2.0_x64-setup.exe",
    installer_download_url:
      "https://github.com/hhanmj/EOStage/releases/download/v0.2.0/EOStage_0.2.0_x64-setup.exe",
    installer_sha256: "a".repeat(64),
    installer_size_bytes: 52_000_000,
    install_strategy: "windows_installer",
    checked_at: "2026-12-01T08:05:00Z",
    status: "update_available",
    message_zh: "发现新版本 v0.2.0（当前 0.1.4），可下载安装。",
    ...overrides,
  };
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  window.localStorage.clear();
  setCurrentLocale("zh-CN");
});

test("NotificationPopover surfaces discovered updates with unread state and opens AppUpdateDialog on click", async () => {
  const opened: AppUpdateCheckResultView[] = [];
  const update = sampleUpdate();

  const view = render(
    <I18nProvider>
      <NotificationPopover
        open={true}
        onClose={() => {}}
        availableUpdate={update}
        onOpenUpdateDialog={(u) => opened.push(u)}
      />
    </I18nProvider>,
  );

  // Unread tab reflects discovered update even when task notifications are empty
  const unreadTab = view.getByTestId("notification-tab-unread");
  assert.ok(unreadTab.textContent?.includes("1"));

  const updateItem = view.getByTestId("notification-update-item");
  assert.ok(updateItem.textContent?.includes("发现新版本 v0.2.0"));

  // Visible in Unread tab too
  fireEvent.click(unreadTab);
  assert.ok(view.getByTestId("notification-update-item"));

  // Clicking update item opens AppUpdateDialog and marks it read
  fireEvent.click(view.getByTestId("notification-tab-all"));
  fireEvent.click(view.getByTestId("notification-update-item"));
  assert.equal(opened.length, 1);
  assert.equal(opened[0].latest_version, "v0.2.0");
  assert.ok(view.getByTestId("notification-tab-unread").textContent?.includes("0"));
});

test("AppUpdateUi preference defaults and cooldown helpers enforce notify-only default and error-exempt cooldown", () => {
  window.localStorage.clear();
  assert.equal(readAutoCheckEnabled(), true);
  assert.equal(readAutoUpdateEnabled(), false);

  assert.equal(shouldRecordUpdateCheckCooldown("update_available"), true);
  assert.equal(shouldRecordUpdateCheckCooldown("up_to_date"), true);
  assert.equal(shouldRecordUpdateCheckCooldown("offline_error"), false);
  assert.equal(shouldRecordUpdateCheckCooldown("no_release"), false);

  const now = Date.now();
  assert.equal(shouldRunPeriodicUpdateCheck(now, 0), true);
  assert.equal(shouldRunPeriodicUpdateCheck(now, now - 60_000), false);
  assert.equal(
    shouldRunPeriodicUpdateCheck(now, now - UPDATE_CHECK_COOLDOWN_MS - 1),
    true,
  );

  // Dynamic timer scheduling honors remaining cooldown from lastSuccessfulCheckAt
  assert.equal(
    computeNextUpdateCheckDelayMs(now, 0, 0),
    UPDATE_CHECK_STARTUP_DELAY_MS,
  );
  const fiveHoursMs = 5 * 60 * 60 * 1000;
  assert.equal(
    computeNextUpdateCheckDelayMs(now, now - fiveHoursMs, 0),
    UPDATE_CHECK_COOLDOWN_MS - fiveHoursMs,
  );
  assert.equal(
    computeNextUpdateCheckDelayMs(now, now - UPDATE_CHECK_COOLDOWN_MS - 500, 0),
    UPDATE_CHECK_STARTUP_DELAY_MS,
  );
  // Errors back off exponentially starting at 5m capped at 60m without locking out 6h
  assert.equal(
    computeNextUpdateCheckDelayMs(now, 0, 1),
    UPDATE_CHECK_ERROR_BACKOFF_BASE_MS,
  );
  assert.equal(
    computeNextUpdateCheckDelayMs(now, 0, 2),
    UPDATE_CHECK_ERROR_BACKOFF_BASE_MS * 2,
  );
  assert.equal(
    computeNextUpdateCheckDelayMs(now, 0, 10),
    UPDATE_CHECK_ERROR_BACKOFF_MAX_MS,
  );
});

test("DesktopWorkbench auto-checks by default (notify only), skips cooldown on offline_error, retries on online/focus, surfaces in NotificationPopover, and completes Windows installer handoff without false error", async () => {
  const scopedSource = (url: string): string =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
  const hooks = registerHooks({
    load(url, context, nextLoad) {
      if (url.endsWith("/DesktopWorkbench.tsx") || url.endsWith("/DesktopAgentWorkbench.tsx")) {
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(scopedSource(url), { loader: "tsx", format: "esm" }).code,
        };
      }
      return nextLoad(url, context);
    },
  });
  const { DesktopWorkbench } = await import("./DesktopWorkbench");
  hooks.deregister();

  window.localStorage.clear();
  // Ensure autoCheck is unset (defaults to true) and autoDownloadInstall is unset (defaults to false)
  assert.equal(window.localStorage.getItem(UPDATE_AUTO_CHECK_STORAGE_KEY), null);
  assert.equal(window.localStorage.getItem(UPDATE_AUTO_INSTALL_STORAGE_KEY), null);

  let checkCalls = 0;
  let downloadCalls = 0;
  let returnOfflineFirst = true;

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      checkAppUpdate: async () => {
        checkCalls += 1;
        if (returnOfflineFirst) {
          return {
            current_version: "0.1.4",
            latest_version: null,
            has_update: false,
            release_url: null,
            release_notes: null,
            published_at: null,
            installer_asset_name: null,
            installer_download_url: null,
            installer_sha256: null,
            installer_size_bytes: null,
            install_strategy: "open_release_page",
            checked_at: "2026-12-01T08:00:00Z",
            status: "offline_error",
            message_zh: "检查更新失败：暂时无法连接发布服务器",
          };
        }
        return sampleUpdate();
      },
      downloadAndApplyAppUpdate: async (req) => {
        downloadCalls += 1;
        return {
          downloaded_path: "/tmp/updates/EOStage_0.2.0_x64-setup.exe",
          sha256: req.expected_sha256 ?? "a".repeat(64),
          size_bytes: 52_000_000,
          launched: true,
          should_exit: true,
          install_strategy: "windows_installer",
          message_zh: "新版安装包校验通过并已启动安装程序",
        };
      },
    },
  });

  const view = render(
    <I18nProvider>
      <DesktopWorkbench dark={false} onToggleDark={() => {}} />
    </I18nProvider>,
  );

  // 1. Default-on auto-check runs ~2.5s after mount even though autoDownloadInstall is disabled
  await waitFor(() => assert.equal(checkCalls, 1), { timeout: 5000 });
  assert.equal(downloadCalls, 0, "autoCheck must be notify-only and never auto-download");
  // offline_error MUST NOT persist 6-hour cooldown
  assert.equal(readLastUpdateCheckAt(), 0);
  assert.equal(window.localStorage.getItem(UPDATE_LAST_CHECK_AT_STORAGE_KEY), null);
  assert.equal(view.queryByTestId("titlebar-update-pill"), null);

  // 2. Coming online triggers immediate retry because offline_error did not record cooldown
  returnOfflineFirst = false;
  await act(async () => {
    window.dispatchEvent(new Event("online"));
  });
  await waitFor(() => assert.equal(checkCalls, 2));
  assert.equal(downloadCalls, 0, "autoCheck must still never auto-download when opt-in is false");
  assert.ok(readLastUpdateCheckAt() > 0, "update_available must record cooldown timestamp");

  // 3. Immediate focus within 6h cooldown must NOT fire redundant check
  await act(async () => {
    window.dispatchEvent(new Event("focus"));
  });
  assert.equal(checkCalls, 2);

  // 4. Discovered update appears BOTH in titlebar pill AND Notification Center (bell / inbox)
  await waitFor(() => assert.ok(view.getByTestId("titlebar-update-pill")));

  // Open Notification Center (rail inbox button in expanded sidebar, or bell in collapsed)
  const inboxBtn =
    view.queryByTestId("rail-open-inbox-btn") ??
    view.getByRole("button", { name: "通知" });
  fireEvent.click(inboxBtn);
  const notifUpdateItem = await waitFor(() =>
    view.getByTestId("notification-update-item"),
  );
  assert.ok(notifUpdateItem.textContent?.includes("v0.2.0"));

  // Clicking Notification Center update entry opens AppUpdateDialog
  fireEvent.click(notifUpdateItem);
  await waitFor(() => assert.ok(view.getByTestId("app-update-dialog")));

  // 5. Clicking Download Update completes Windows detached launch + should_exit handoff cleanly with green success banner
  await act(async () => {
    fireEvent.click(view.getByTestId("update-dialog-download-btn"));
  });
  await waitFor(() => assert.equal(downloadCalls, 1));
  await waitFor(() => {
    const status = view.getByTestId("update-dialog-status");
    assert.ok(status.textContent?.includes("自动退出"));
    assert.ok(!status.textContent?.includes("失败"));
  });

  // 6. When 6h cooldown expires, window focus triggers periodic re-check cleanly
  writeLastUpdateCheckAt(Date.now() - UPDATE_CHECK_COOLDOWN_MS - 1000);
  await act(async () => {
    window.dispatchEvent(new Event("focus"));
  });
  await waitFor(() => assert.equal(checkCalls, 3));
  cleanup();
  clearTestDesktopShellBridge();
});

test("DesktopWorkbench coalesces concurrent background and manual About update checks without dropping results", async () => {
  cleanup();
  clearTestDesktopShellBridge();
  const scopedSource = (url: string): string =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
  const hooks = registerHooks({
    load(url, context, nextLoad) {
      if (url.endsWith("/DesktopWorkbench.tsx") || url.endsWith("/DesktopAgentWorkbench.tsx")) {
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(scopedSource(url), { loader: "tsx", format: "esm" }).code,
        };
      }
      return nextLoad(url, context);
    },
  });
  const { DesktopWorkbench } = await import("./DesktopWorkbench");
  hooks.deregister();

  window.localStorage.clear();
  let checkCalls = 0;
  let resolveCheck: ((value: AppUpdateCheckResultView) => void) | null = null;

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      checkAppUpdate: () => {
        checkCalls += 1;
        return new Promise<AppUpdateCheckResultView>((resolve) => {
          resolveCheck = resolve;
        });
      },
    },
  });

  render(
    <I18nProvider>
      <DesktopWorkbench dark={false} onToggleDark={() => {}} />
    </I18nProvider>,
  );

  try {
    // 1. Wait for startup background update check to enter in-flight state
    await waitFor(() => assert.equal(checkCalls, 1), { timeout: 5000 });
    assert.ok(resolveCheck, "background update check should be in flight");

    // 2. While background check is still pending, user opens About EOStage and clicks Check for Updates
    const aboutBtn = await waitFor(() => {
      const btn = document.querySelector('[data-testid="rail-open-about-btn"]');
      assert.ok(btn);
      return btn as HTMLElement;
    });
    fireEvent.click(aboutBtn);

    const manualCheckBtn = await waitFor(() => {
      const btn = document.querySelector('[data-testid="about-check-update-btn"]');
      assert.ok(btn);
      return btn as HTMLElement;
    });
    fireEvent.click(manualCheckBtn);

    // Must share the in-flight check instead of launching a second checkAppUpdate() call
    assert.equal(checkCalls, 1);

    // 3. Resolve the shared promise once and confirm BOTH titlebar pill and About modal receive v0.2.0
    await act(async () => {
      resolveCheck?.(sampleUpdate());
    });

    await waitFor(() => {
      const pill = document.querySelector('[data-testid="titlebar-update-pill"]');
      assert.ok(pill);
    });
    await waitFor(() => {
      const modalStatus = document.querySelector('[data-testid="about-update-status"]');
      assert.ok(modalStatus?.textContent?.includes("v0.2.0"));
    });
    assert.equal(checkCalls, 1);
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("Update progress rejects stale attempts and sequences and formats live speeds", () => {
  const event = { version: "0.2.0", attempt_id: "active", phase: "downloading", downloaded_bytes: 512, sequence: 2 } as const;
  const accepts = (patch: Partial<import("@/shell/api/appUpdateUi").AppUpdateDownloadProgress>) =>
    shouldAcceptUpdateProgressEvent({ ...event, ...patch }, 1, "v0.2.0", "active");
  assert.equal(accepts({}), true);
  assert.equal(accepts({ attempt_id: "old" }), false);
  assert.equal(accepts({ version: "0.1.0" }), false);
  assert.equal(accepts({ sequence: 1 }), false);
  assert.equal(accepts({ sequence: undefined }), true);
  const speed = (bps: number) =>
    formatUpdateProgressReadout({ ...event, speed_bytes_per_sec: bps }, () => "progress");
  assert.equal(speed(2 * 1024 * 1024), "progress · 2.0 MB/s");
  assert.equal(speed(512 * 1024), "progress · 512 KB/s");
  assert.equal(speed(0), "progress");
});

test("DesktopWorkbench runs one cold-start check inside 6h cooldown, preserves focus cooldown, and renders a non-blocking update toast without auto-opening modal", async () => {
  const scopedSource = (url: string): string =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
  const hooks = registerHooks({
    load(url, context, nextLoad) {
      if (url.endsWith("/DesktopWorkbench.tsx") || url.endsWith("/DesktopAgentWorkbench.tsx")) {
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(scopedSource(url), { loader: "tsx", format: "esm" }).code,
        };
      }
      return nextLoad(url, context);
    },
  });
  const { DesktopWorkbench } = await import("./DesktopWorkbench");
  hooks.deregister();

  window.localStorage.clear();
  // Seed lastUpdateCheckAt inside the 6-hour cooldown (only 10 minutes ago)
  writeLastUpdateCheckAt(Date.now() - 10 * 60 * 1000);

  let checkCalls = 0;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      checkAppUpdate: async () => {
        checkCalls += 1;
        return sampleUpdate({ latest_version: "v0.2.0" });
      },
    },
  });

  const view = render(
    <I18nProvider>
      <DesktopWorkbench dark={false} onToggleDark={() => {}} />
    </I18nProvider>,
  );

  try {
    // 1. Cold-start check runs once after startup delay even inside the 6h cooldown
    await waitFor(() => assert.equal(checkCalls, 1), { timeout: 5000 });

    // 2. Non-blocking top-right toast appears (clear of bottom-right ProgressNotificationHost); modal MUST NOT auto-open
    const toast = await waitFor(() => view.getByTestId("app-update-available-toast"));
    assert.ok(toast.textContent?.includes("发现新版本 v0.2.0"));
    assert.ok(
      toast.className.includes("top-14") && toast.className.includes("right-4"),
      `expected toast anchored at top-14 right-4, got: ${toast.className}`,
    );
    assert.ok(
      toast.className.includes("z-[2450]"),
      `expected toast z-[2450], got: ${toast.className}`,
    );
    assert.ok(
      !toast.className.includes("bottom-4"),
      `expected toast not to collide with bottom-4 ProgressNotificationHost, got: ${toast.className}`,
    );
    assert.equal(view.queryByTestId("app-update-dialog"), null);

    // 3. Subsequent window focus within 6h cooldown still respects cooldown and does not spam API
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
    });
    assert.equal(checkCalls, 1);

    // 4. Clicking 查看更新 opens AppUpdateDialog and hides the toast permanently for this session
    fireEvent.click(view.getByTestId("app-update-toast-view-btn"));
    await waitFor(() => assert.ok(view.getByTestId("app-update-dialog")));
    assert.equal(view.queryByTestId("app-update-available-toast"), null);

    // Closing the modal does NOT re-show the toast in the same session
    fireEvent.click(view.getByTestId("update-dialog-close-btn"));
    await waitFor(() => assert.equal(view.queryByTestId("app-update-dialog"), null));
    assert.equal(view.queryByTestId("app-update-available-toast"), null);
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("DesktopWorkbench suppresses app-update-available-toast while welcomeOnboardingOpen is active", async () => {
  const scopedSource = (url: string): string =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
  const hooks = registerHooks({
    load(url, context, nextLoad) {
      if (url.endsWith("/DesktopWorkbench.tsx") || url.endsWith("/DesktopAgentWorkbench.tsx")) {
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(scopedSource(url), { loader: "tsx", format: "esm" }).code,
        };
      }
      return nextLoad(url, context);
    },
  });
  const { DesktopWorkbench } = await import("./DesktopWorkbench");
  hooks.deregister();

  window.localStorage.clear();
  const prevHash = window.location.hash;
  window.location.hash = "#onboarding=1";

  let checkCalls = 0;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      checkAppUpdate: async () => {
        checkCalls += 1;
        return sampleUpdate({ latest_version: "v0.2.0" });
      },
    },
  });

  const view = render(
    <I18nProvider>
      <DesktopWorkbench dark={false} onToggleDark={() => {}} />
    </I18nProvider>,
  );

  try {
    await waitFor(() => assert.equal(checkCalls, 1), { timeout: 5000 });
    // Give React a tick to commit any update state after checkAppUpdate resolves
    await new Promise((r) => setTimeout(r, 50));
    // Toast MUST stay suppressed while full-screen welcome onboarding is open
    assert.equal(view.queryByTestId("app-update-available-toast"), null);
    assert.equal(view.queryByTestId("app-update-dialog"), null);
  } finally {
    window.location.hash = prevHash;
    cleanup();
    clearTestDesktopShellBridge();
  }
});
