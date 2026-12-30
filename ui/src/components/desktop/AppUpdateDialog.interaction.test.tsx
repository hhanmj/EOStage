import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { act, waitFor } from "@testing-library/react";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import { I18nProvider, LOCALE_STORAGE_KEY } from "@/i18n";
import { emitLocalDesktopHostEvent } from "@/lib/desktopHostEvents";
import { NotificationPopover } from "./NotificationPopover";
import { DesktopTitlebar } from "./DesktopTitlebar";
import { AppUpdateDialog } from "./AppUpdateDialog";
import {
  type AppUpdateCheckResultView,
  isVersionSkipped,
  readAutoUpdateEnabled,
  readSkippedUpdateVersion,
  writeSkippedUpdateVersion,
} from "@/shell/api/appUpdateUi";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  window.localStorage.clear();
});

function sampleUpdate(overrides: Partial<AppUpdateCheckResultView> = {}): AppUpdateCheckResultView {
  return {
    current_version: "0.1.4",
    latest_version: "v0.2.0",
    has_update: true,
    release_url: "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
    release_notes:
      "## 新功能\n- 顶部栏更新提醒与悬浮更新日志\n- 支持下载后自动启动覆盖安装\n\n## 问题修复\n- 修复设置侧边栏收起后图标消失问题\n",
    published_at: "2026-11-30T08:00:00Z",
    installer_asset_name: "EOStage_0.2.0_aarch64.dmg",
    installer_download_url:
      "https://github.com/hhanmj/EOStage/releases/download/v0.2.0/EOStage_0.2.0_aarch64.dmg",
    installer_sha256: "a".repeat(64),
    installer_size_bytes: 52_000_000,
    install_strategy: "macos_installer",
    checked_at: "2026-11-30T08:05:00Z",
    status: "update_available",
    message_zh: "发现新版本 v0.2.0（当前 0.1.4），可下载安装。",
    ...overrides,
  };
}

test("Titlebar Update pill displays hover changelog, opens Update dialog, persists auto-install & skip, and invokes verified installer download", async () => {
  const downloadedRequests: unknown[] = [];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      downloadAndApplyAppUpdate: async (req) => {
        downloadedRequests.push(req);
        return {
          downloaded_path: "/tmp/updates/0.2.0-EOStage_0.2.0_aarch64.dmg",
          sha256: req.expected_sha256,
          size_bytes: 52_000_000,
          launched: true,
          install_strategy: "macos_installer",
          message_zh: "新版安装包校验通过并已启动安装程序：EOStage_0.2.0_aarch64.dmg",
        };
      },
    },
  });

  function Harness() {
    const [rawUpdate] = useState<AppUpdateCheckResultView>(sampleUpdate());
    const [skipped, setSkipped] = useState<string | null>(() => readSkippedUpdateVersion());
    const [open, setOpen] = useState(false);

    const visibleUpdate =
      rawUpdate.has_update && !isVersionSkipped(rawUpdate.latest_version, skipped)
        ? rawUpdate
        : null;

    return (
      <I18nProvider>
        <DesktopTitlebar
          availableUpdate={visibleUpdate}
          onOpenUpdateDialog={() => setOpen(true)}
        />
        <AppUpdateDialog
          open={open}
          update={visibleUpdate}
          onClose={() => setOpen(false)}
          onSkipVersion={(v) => {
            writeSkippedUpdateVersion(v);
            setSkipped(v);
          }}
        />
      </I18nProvider>
    );
  }

  const view = render(<Harness />);
  const pill = view.getByTestId("titlebar-update-pill");
  assert.equal(pill.textContent?.trim(), "更新");

  // Hover pill shows categorized changelog popover
  fireEvent.mouseEnter(pill);
  const popover = await waitFor(() => view.getByTestId("titlebar-update-changelog-popover"));
  assert.ok(popover.textContent?.includes("v0.2.0 更新日志"));
  assert.ok(popover.textContent?.includes("2026年11月30日"));
  assert.ok(popover.textContent?.includes("新功能"));
  assert.ok(popover.textContent?.includes("问题修复"));

  // Click pill opens modal dialog
  fireEvent.click(pill);
  const dialog = await waitFor(() => view.getByTestId("app-update-dialog"));
  assert.ok(dialog);
  assert.ok(view.getByTestId("update-dialog-title").textContent?.includes("发现新版本 v0.2.0"));
  assert.equal(view.getByTestId("update-dialog-release-date").textContent, "2026年11月30日");

  // Auto-update checkbox defaults to false and persists when toggled
  const checkbox = view.getByTestId("update-dialog-auto-checkbox") as HTMLInputElement;
  assert.equal(checkbox.checked, false);
  assert.equal(readAutoUpdateEnabled(), false);
  fireEvent.click(checkbox);
  assert.equal(checkbox.checked, true);
  assert.equal(readAutoUpdateEnabled(), true);

  // Download button calls hardened backend installer download (without caller-supplied download_url)
  await act(async () => {
    fireEvent.click(view.getByTestId("update-dialog-download-btn"));
  });
  await waitFor(() => assert.equal(downloadedRequests.length, 1));
  const req = downloadedRequests[0] as Record<string, unknown>;
  assert.equal(typeof req.attempt_id, "string");
  assert.ok((req.attempt_id as string).length > 0);
  const { attempt_id: _ignoredAttemptId, ...restReq } = req;
  assert.deepEqual(restReq, {
    version: "v0.2.0",
    asset_name: "EOStage_0.2.0_aarch64.dmg",
    expected_sha256: "a".repeat(64),
    launch_after_download: true,
  });

  // Skip button persists skipped version and hides top-bar pill
  fireEvent.click(view.getByTestId("update-dialog-skip-btn"));
  assert.equal(view.queryByTestId("app-update-dialog"), null);
  assert.equal(view.queryByTestId("titlebar-update-pill"), null);
  assert.equal(readSkippedUpdateVersion(), "0.2.0");
});

test("AppUpdateDialog enforces single-flight close/reopen protection, z-[2600] overlay, and localized launch feedback", async () => {
  let resolveDownload!: (val: {
    downloaded_path: string;
    sha256: string;
    size_bytes: number;
    launched: boolean;
    install_strategy: string;
    message_zh: string;
  }) => void;
  let calls = 0;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      downloadAndApplyAppUpdate: () => {
        calls += 1;
        return new Promise((resolve) => {
          resolveDownload = resolve;
        });
      },
    },
  });

  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  let closedCount = 0;
  const view = render(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate()}
        onClose={() => {
          closedCount += 1;
        }}
        onSkipVersion={() => {}}
      />
    </I18nProvider>
  );

  // z-[2600] stacking above secondary modals/popovers
  const overlay = view.getByTestId("app-update-dialog-overlay");
  assert.ok(overlay.className.includes("z-[2600]"), `expected z-[2600], got ${overlay.className}`);

  fireEvent.click(view.getByTestId("update-dialog-download-btn"));
  await waitFor(() => assert.equal(calls, 1));

  try {
    // While downloading, secondary button changes to "Hide to background" and Skip remains ALWAYS clickable (cancels in-flight download + skips + closes).
    const skipBtn = view.getByTestId("update-dialog-skip-btn") as HTMLButtonElement;
    const laterBtn = view.getByTestId("update-dialog-later-btn") as HTMLButtonElement;
    const closeBtn = view.getByTestId("update-dialog-close-btn") as HTMLButtonElement;
    assert.equal(skipBtn.disabled, false);
    assert.equal(laterBtn.disabled, false);
    assert.equal(closeBtn.disabled, false);
    assert.equal(laterBtn.textContent, "Hide to background");

    await new Promise((r) => setTimeout(r, 270));
    fireEvent.click(overlay);
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.click(closeBtn);
    fireEvent.click(laterBtn);
    assert.equal(closedCount, 4);

    // Second click while in-flight cannot spawn a concurrent installer download
    fireEvent.click(view.getByTestId("update-dialog-download-btn"));
    assert.equal(calls, 1);
  } finally {
    await act(async () => {
      resolveDownload({
        downloaded_path: "/tmp/updates/0.2.0.dmg",
        sha256: "a".repeat(64),
        size_bytes: 52_000_000,
        launched: true,
        install_strategy: "macos_installer",
        message_zh: "CHINESE_SHOULD_NOT_APPEAR_IN_EN",
      });
    });
  }

  const statusEl = await waitFor(() => view.getByTestId("update-dialog-status"));
  assert.ok(!statusEl.textContent?.includes("CHINESE_SHOULD_NOT_APPEAR_IN_EN"));
  assert.ok(statusEl.textContent?.includes("Installer verified and launched"));
});

test("AppUpdateDialog freezes update metadata snapshot when props change while open and falls back to release URL without verified digest", async () => {
  const openedUrls: string[] = [];
  const downloadedRequests: unknown[] = [];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      downloadAndApplyAppUpdate: async (req) => {
        downloadedRequests.push(req);
        return {
          downloaded_path: "/tmp/updates/0.2.0.dmg",
          sha256: req.expected_sha256,
          size_bytes: 1000,
          launched: false,
          install_strategy: "macos_installer",
          message_zh: "saved",
        };
      },
      openExternalUrl: async (url: string) => {
        openedUrls.push(url);
        return { ok: true, url };
      },
    },
  });

  function SnapshotHarness() {
    const [upd, setUpd] = useState<AppUpdateCheckResultView>(
      sampleUpdate({
        latest_version: "v0.2.0",
        install_strategy: "open_release_page",
        installer_sha256: null,
      })
    );
    return (
      <I18nProvider>
        <button
          type="button"
          data-testid="mutate-update-prop"
          onClick={() =>
            setUpd(
              sampleUpdate({
                latest_version: "v0.9.9",
                release_url: "https://github.com/hhanmj/EOStage/releases/tag/v0.9.9",
                install_strategy: "macos_installer",
              })
            )
          }
        >
          mutate
        </button>
        <AppUpdateDialog
          open={true}
          update={upd}
          onClose={() => {}}
          onSkipVersion={() => {}}
        />
      </I18nProvider>
    );
  }

  const view = render(<SnapshotHarness />);
  assert.ok(view.getByTestId("update-dialog-title").textContent?.includes("v0.2.0"));
  // On open_release_page hosts (e.g. Linux), hide the dead auto-download checkbox and label CTA clearly.
  assert.equal(view.queryByTestId("update-dialog-auto-checkbox"), null);
  assert.ok(!view.getByTestId("update-dialog-download-btn").textContent?.includes("下载并安装"));

  // Mutating update prop while dialog is open must NOT alter frozen dialog target
  fireEvent.click(view.getByTestId("mutate-update-prop"));
  assert.ok(view.getByTestId("update-dialog-title").textContent?.includes("v0.2.0"));

  await act(async () => {
    fireEvent.click(view.getByTestId("update-dialog-download-btn"));
  });
  assert.equal(downloadedRequests.length, 0);
  assert.deepEqual(openedUrls, ["https://github.com/hhanmj/EOStage/releases/tag/v0.2.0"]);
});

test("DesktopTitlebar update pill reflects background auto-update busy and failure states", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge(base);

  const view = render(
    <I18nProvider>
      <DesktopTitlebar
        availableUpdate={sampleUpdate()}
        updateInstallBusy={true}
        updateInstallStatus={null}
      />
    </I18nProvider>
  );

  const busyPill = view.getByTestId("titlebar-update-pill");
  assert.equal(busyPill.getAttribute("aria-busy"), "true");
  assert.ok(busyPill.textContent?.includes("更新"));

  view.rerender(
    <I18nProvider>
      <DesktopTitlebar
        availableUpdate={sampleUpdate()}
        updateInstallBusy={false}
        updateInstallStatus={{ kind: "error", text: "下载安装失败，请点击重试", version: "0.2.0" }}
      />
    </I18nProvider>
  );

  const errorPill = view.getByTestId("titlebar-update-pill");
  assert.equal(errorPill.getAttribute("aria-busy"), "false");
  assert.equal(errorPill.getAttribute("title"), "下载安装失败，请点击重试");

  // Stale error tagged for 0.2.0 must never render on a 0.3.0 pill
  view.rerender(
    <I18nProvider>
      <DesktopTitlebar
        availableUpdate={sampleUpdate({ latest_version: "v0.3.0" })}
        updateInstallBusy={false}
        updateInstallStatus={{ kind: "error", text: "下载安装失败，请点击重试", version: "0.2.0" }}
      />
    </I18nProvider>
  );
  const newerPill = view.getByTestId("titlebar-update-pill");
  assert.equal(newerPill.getAttribute("title"), null);

  // Frozen open v0.2.0 dialog preserves v0.2.0 status even if props update to v0.3.0, and ignores v0.3.0 errors
  const dlgView = render(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({ latest_version: "v0.2.0" })}
        statusMessage={{ kind: "error", text: "v0.2.0 failure", version: "0.2.0" }}
        onStartDownload={() => {}}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>
  );
  assert.ok(dlgView.getByText("v0.2.0 failure"));
  dlgView.rerender(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({ latest_version: "v0.3.0" })}
        statusMessage={{ kind: "error", text: "v0.2.0 failure", version: "0.2.0" }}
        onStartDownload={() => {}}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>
  );
  assert.ok(dlgView.getByText("v0.2.0 failure"));
  dlgView.rerender(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({ latest_version: "v0.3.0" })}
        statusMessage={{ kind: "error", text: "v0.3.0 failure", version: "0.3.0" }}
        onStartDownload={() => {}}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>
  );
  assert.equal(dlgView.queryByText("v0.3.0 failure"), null);

  // Scoped downloadingVersion + statusByVersion: busy & status belong strictly to frozen 0.2.0 and never leak to/from 0.3.0
  dlgView.rerender(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({ latest_version: "v0.3.0" })}
        downloading={true}
        downloadingVersion="0.2.0"
        statusByVersion={{
          "0.2.0": { kind: "error", text: "retained 0.2.0 error", version: "0.2.0" },
          "0.3.0": { kind: "success", text: "other 0.3.0 success", version: "0.3.0" },
        }}
        onStartDownload={() => {}}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>
  );
  assert.ok(dlgView.getByText("retained 0.2.0 error"));
  assert.equal(dlgView.queryByText("other 0.3.0 success"), null);
  assert.ok(dlgView.getByTestId("update-dialog-download-btn").textContent?.includes("正在下载校验"));
  dlgView.unmount();

  // Freshly opened 0.3.0 dialog does NOT show 0.2.0 spinner text while still preventing concurrent download launch
  const dlgV3 = render(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({ latest_version: "v0.3.0" })}
        downloading={true}
        downloadingVersion="0.2.0"
        statusByVersion={{
          "0.2.0": { kind: "error", text: "retained 0.2.0 error", version: "0.2.0" },
        }}
        onStartDownload={() => {}}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>
  );
  assert.equal(dlgV3.queryByText("retained 0.2.0 error"), null);
  const v3DownloadBtn = dlgV3.getByTestId("update-dialog-download-btn") as HTMLButtonElement;
  assert.equal(v3DownloadBtn.disabled, true);
  assert.ok(!v3DownloadBtn.textContent?.includes("正在下载校验"));
  dlgV3.unmount();
});

test("AppUpdateDialog standalone mode isolates completion status by version after background hiding", async () => {
  let resolveDownload!: (val: {
    downloaded_path: string;
    sha256: string;
    size_bytes: number;
    launched: boolean;
    install_strategy: string;
    message_zh: string;
  }) => void;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      downloadAndApplyAppUpdate: () =>
        new Promise((resolve) => {
          resolveDownload = resolve;
        }),
    },
  });

  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  const view = render(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({ latest_version: "v0.2.0" })}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>,
  );

  fireEvent.click(view.getByTestId("update-dialog-download-btn"));
  await waitFor(() => assert.equal((view.getByTestId("update-dialog-later-btn") as HTMLButtonElement).textContent, "Hide to background"));

  // Reopen for v0.3.0 while standalone v0.2.0 download is still in flight
  view.rerender(
    <I18nProvider>
      <AppUpdateDialog
        open={false}
        update={sampleUpdate({ latest_version: "v0.2.0" })}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>,
  );
  view.rerender(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({ latest_version: "v0.3.0" })}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>,
  );

  assert.equal((view.getByTestId("update-dialog-later-btn") as HTMLButtonElement).textContent, "Later");
  await act(async () => {
    resolveDownload({
      downloaded_path: "/tmp/updates/0.2.0.dmg",
      sha256: "a".repeat(64),
      size_bytes: 52_000_000,
      launched: true,
      install_strategy: "macos_installer",
      message_zh: "ok",
    });
  });

  assert.equal(view.queryByTestId("update-dialog-status") === null, true);
});

test("AppUpdateDialog standalone mode syncs completion and failure to remounted instances after initiating dialog unmounts", async () => {
  type ApplyResult = {
    downloaded_path: string;
    sha256: string;
    size_bytes: number;
    launched: boolean;
    install_strategy: string;
    message_zh: string;
  };
  let resolveFirst!: (val: ApplyResult) => void;
  let rejectSecond!: (err: Error) => void;
  let callIndex = 0;

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      downloadAndApplyAppUpdate: () => {
        callIndex += 1;
        if (callIndex === 1) {
          return new Promise<ApplyResult>((resolve) => {
            resolveFirst = resolve;
          });
        }
        return new Promise<ApplyResult>((_resolve, reject) => {
          rejectSecond = reject;
        });
      },
    },
  });

  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");

  // 1. Mount A starts download v0.2.1, then A unmounts while download is still in flight
  const viewA = render(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({ latest_version: "v0.2.1" })}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>,
  );
  fireEvent.click(viewA.getByTestId("update-dialog-download-btn"));
  await waitFor(() =>
    assert.equal(
      (viewA.getByTestId("update-dialog-download-btn") as HTMLButtonElement).disabled,
      true,
    ),
  );
  viewA.unmount();

  // 2. Replacement instance B mounts for v0.2.1 while in flight -> busy initially, then settles to completion
  const viewB = render(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({ latest_version: "v0.2.1" })}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>,
  );
  assert.equal(
    (viewB.getByTestId("update-dialog-download-btn") as HTMLButtonElement).disabled,
    true,
  );

  await act(async () => {
    resolveFirst({
      downloaded_path: "/tmp/updates/0.2.1.dmg",
      sha256: "b".repeat(64),
      size_bytes: 48_000_000,
      launched: true,
      install_strategy: "macos_installer",
      message_zh: "ok",
    });
  });

  await waitFor(() => {
    const status = viewB.getByTestId("update-dialog-status");
    assert.ok(status.textContent?.includes("Installer verified and launched"));
    assert.equal(
      (viewB.getByTestId("update-dialog-download-btn") as HTMLButtonElement).disabled,
      false,
    );
  });
  viewB.unmount();

  // 3. Verify rejection path across unmount -> remount resets busy state and shows error feedback
  const viewC = render(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({ latest_version: "v0.2.2" })}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>,
  );
  fireEvent.click(viewC.getByTestId("update-dialog-download-btn"));
  await waitFor(() =>
    assert.equal(
      (viewC.getByTestId("update-dialog-download-btn") as HTMLButtonElement).disabled,
      true,
    ),
  );
  viewC.unmount();

  const viewD = render(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({ latest_version: "v0.2.2" })}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>,
  );
  await act(async () => {
    rejectSecond(new Error("network timeout"));
  });

  await waitFor(() => {
    const status = viewD.getByTestId("update-dialog-status");
    assert.ok(status.textContent && status.textContent.length > 0);
    assert.equal(
      (viewD.getByTestId("update-dialog-download-btn") as HTMLButtonElement).disabled,
      false,
    );
  });
});

test("AppUpdateDialog renders theme-aware EOStage logo in Light & Dark modes and shows clean macOS DMG & Windows auto-exit feedback", async () => {
  const root = document.documentElement;
  root.classList.remove("dark");
  root.removeAttribute("data-theme");

  const base = createWorkbenchTestDesktopShellBridge();
  let nextStrategy: "macos_app_tar_gz" | "macos_installer" | "windows_installer" = "macos_installer";
  let nextShouldExit = false;
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      downloadAndApplyAppUpdate: async (req) => ({
        downloaded_path:
          nextStrategy === "windows_installer"
            ? "/tmp/updates/EOStage_0.2.0_x64-setup.exe"
            : nextStrategy === "macos_app_tar_gz"
              ? "/tmp/updates/EOStage_0.2.0_aarch64.app.tar.gz"
              : "/tmp/updates/EOStage_0.2.0_aarch64.dmg",
        sha256: req.expected_sha256 ?? "a".repeat(64),
        size_bytes: 52_000_000,
        launched: true,
        should_exit: nextShouldExit,
        install_strategy: nextStrategy,
        message_zh: "ok",
      }),
    },
  });

  // 1. Light mode logo + macOS DMG hint in zh-CN
  const macView = render(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({
          latest_version: "v0.1.3",
          install_strategy: "macos_installer",
        })}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>,
  );
  const logoLight = macView.getByTestId("update-dialog-logo");
  assert.equal(logoLight.getAttribute("data-theme-mode"), "light");
  assert.equal((logoLight as HTMLElement).style.color, "rgb(20, 20, 19)");

  // Switch to Dark theme and verify SVG symbol turns crisp light ink (#F5F5F3) instead of blank dark square
  await act(async () => {
    root.classList.add("dark");
  });
  await waitFor(() => {
    const logoDark = macView.getByTestId("update-dialog-logo");
    assert.equal(logoDark.getAttribute("data-theme-mode"), "dark");
    assert.equal((logoDark as HTMLElement).style.color, "rgb(245, 245, 243)");
  });

  await act(async () => {
    fireEvent.click(macView.getByTestId("update-dialog-download-btn"));
  });
  await waitFor(() => {
    const status = macView.getByTestId("update-dialog-status");
    assert.equal(
      status.textContent,
      "已打开安装包，请拖入「应用程序」替换并重新启动",
    );
    assert.ok(!status.textContent?.includes("失败"));
  });
  macView.unmount();

  // 2. Windows detached installer launch with should_exit=true -> green auto-exit banner, never false error
  nextStrategy = "windows_installer";
  nextShouldExit = true;
  const winView = render(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({
          latest_version: "v0.1.3",
          installer_asset_name: "EOStage_0.1.3_x64-setup.exe",
          installer_download_url:
            "https://github.com/hhanmj/EOStage/releases/download/v0.1.3/EOStage_0.1.3_x64-setup.exe",
          install_strategy: "windows_installer",
        })}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>,
  );

  await act(async () => {
    fireEvent.click(winView.getByTestId("update-dialog-download-btn"));
  });
  await waitFor(() => {
    const status = winView.getByTestId("update-dialog-status");
    assert.ok(status.textContent?.includes("自动退出"));
    assert.ok(!status.textContent?.includes("失败"));
    assert.equal(
      (winView.getByTestId("update-dialog-download-btn") as HTMLButtonElement).disabled,
      true,
    );
  });
  root.classList.remove("dark");
});

test("AppUpdateDialog accepts macos_app_tar_gz for in-app update and shows restart message", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  let calledInAppMacTar = false;
  let openedExternal = false;
  registerTestDesktopShellBridge({
    ...base,
    openExternalUrl: async () => {
      openedExternal = true;
    },
    application: {
      ...base.application,
      downloadAndApplyAppUpdate: async (req) => {
        calledInAppMacTar = true;
        return {
          downloaded_path: "/tmp/updates/EOStage_0.1.9_aarch64.app.tar.gz",
          sha256: req.expected_sha256 ?? "b".repeat(64),
          size_bytes: 48_000_000,
          launched: true,
          should_exit: true,
          install_strategy: "macos_app_tar_gz",
          message_zh: "ok",
        };
      },
    },
  });
  const view = render(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({
          latest_version: "v0.1.9",
          installer_asset_name: "EOStage_0.1.9_aarch64.app.tar.gz",
          installer_download_url:
            "https://github.com/hhanmj/EOStage/releases/download/v0.1.9/EOStage_0.1.9_aarch64.app.tar.gz",
          install_strategy: "macos_app_tar_gz",
        })}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>,
  );
  await waitFor(
    () => {
      const btn = view.getByTestId("update-dialog-download-btn") as HTMLButtonElement;
      assert.equal(btn.disabled, false);
    },
    { timeout: 3000 },
  );
  await act(async () => {
    fireEvent.click(view.getByTestId("update-dialog-download-btn"));
  });
  await waitFor(() => {
    assert.equal(calledInAppMacTar, true);
    assert.equal(openedExternal, false);
    const status = view.getByTestId("update-dialog-status");
    assert.equal(status.textContent, "新版应用校验通过，正在原地替换并自动重启。");
  });
  view.unmount();
});

test("AppUpdateDialog supports live progress phases, background minimize with topbar/notification progress, responsive cancel/skip, idle background start, and stalled retry fallback", async () => {
  const cancelCalls: Array<{ version?: string } | undefined> = [];
  const skippedVersions: string[] = [];
  const openedUrls: string[] = [];
  let rejectDownload!: (err: Error) => void;
  let downloadCalls = 0;

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      downloadAndApplyAppUpdate: () => {
        downloadCalls += 1;
        return new Promise((_resolve, reject) => {
          rejectDownload = reject;
        });
      },
      cancelAppUpdateDownload: async (req) => {
        cancelCalls.push(req);
        return { cancelled: true, version: req?.version ?? null };
      },
      openExternalUrl: async (url: string) => {
        openedUrls.push(url);
        return { ok: true, url };
      },
    },
  });

  function ProgressHarness() {
    const [open, setOpen] = useState(true);
    const [busy, setBusy] = useState(false);
    const [progress, setProgress] = useState<{
      version: string;
      phase: "connecting" | "downloading" | "verifying" | "installing";
      downloaded_bytes: number;
      total_bytes?: number | null;
      bytes_per_second?: number | null;
    } | null>(null);
    const upd = sampleUpdate({ latest_version: "v0.1.4" });

    return (
      <I18nProvider>
        <DesktopTitlebar
          availableUpdate={upd}
          updateInstallBusy={busy}
          updateDownloadProgress={progress}
          onOpenUpdateDialog={() => setOpen(true)}
        />
        <NotificationPopover
          open={true}
          onClose={() => {}}
          availableUpdate={upd}
          updateInstallBusy={busy}
          updateDownloadProgress={progress}
        />
        <AppUpdateDialog
          open={open}
          update={upd}
          downloading={busy}
          downloadingVersion={busy ? "0.1.4" : null}
          downloadProgress={progress}
          onStartDownload={() => {
            setBusy(true);
            setProgress({
              version: "0.1.4",
              phase: "connecting",
              downloaded_bytes: 0,
              total_bytes: 35_800_000,
              bytes_per_second: null,
            });
          }}
          onCancelDownload={(ver) => {
            cancelCalls.push({ version: ver });
            setBusy(false);
            setProgress(null);
          }}
          onClose={() => setOpen(false)}
          onSkipVersion={(ver) => skippedVersions.push(ver)}
        />
        <button
          type="button"
          data-testid="emit-dl-progress"
          onClick={() =>
            setProgress({
              version: "0.1.4",
              phase: "downloading",
              downloaded_bytes: 12_400_000,
              total_bytes: 35_800_000,
              bytes_per_second: 2_100_000,
            })
          }
        >
          dl
        </button>
        <button
          type="button"
          data-testid="emit-verify-progress"
          onClick={() =>
            setProgress({
              version: "0.1.4",
              phase: "verifying",
              downloaded_bytes: 35_800_000,
              total_bytes: 35_800_000,
              bytes_per_second: null,
            })
          }
        >
          verify
        </button>
      </I18nProvider>
    );
  }

  const view = render(<ProgressHarness />);

  // Dark-mode checkbox must use custom appearance-none styling rather than raw native box
  const checkbox = view.getByTestId("update-dialog-auto-checkbox") as HTMLInputElement;
  assert.ok(checkbox.className.includes("appearance-none"));

  // 1. Clicking 后台下载 while idle starts download AND immediately closes dialog to background
  fireEvent.click(view.getByTestId("update-dialog-later-btn"));
  assert.equal(view.queryByTestId("app-update-dialog"), null);
  assert.ok(view.getByTestId("titlebar-update-pill").textContent?.includes("连接中"));

  // Emit downloading progress -> topbar pill & NotificationPopover show live % / MB readout
  fireEvent.click(view.getByTestId("emit-dl-progress"));
  assert.ok(view.getByTestId("titlebar-update-pill").textContent?.includes("35%"));
  assert.ok(view.getByTestId("notification-update-progress") !== null);
  assert.ok(view.getByTestId("notification-update-item").textContent?.includes("35%"));

  // Reopen dialog from titlebar pill -> live progress bar & MB readout visible
  fireEvent.click(view.getByTestId("titlebar-update-pill"));
  await waitFor(() => assert.ok(view.getByTestId("update-dialog-progress-text").textContent?.includes("35%")));
  assert.equal(view.getByTestId("update-dialog-progress-bar").getAttribute("data-progress-mode"), "determinate");

  // Transition to verifying phase -> indeterminate bar + SHA-256 readout
  fireEvent.click(view.getByTestId("emit-verify-progress"));
  await waitFor(() => assert.ok(view.getByTestId("update-dialog-progress-text").textContent?.includes("SHA-256")));
  assert.equal(view.getByTestId("update-dialog-progress-bar").getAttribute("data-progress-mode"), "indeterminate");
  assert.ok(view.getByTestId("titlebar-update-pill").textContent?.includes("校验中"));

  // 2. Clicking 后台下载 while active download is in progress immediately closes dialog without cancelling
  const cancelsBeforeBg = cancelCalls.length;
  fireEvent.click(view.getByTestId("update-dialog-later-btn"));
  assert.equal(view.queryByTestId("app-update-dialog"), null);
  assert.equal(cancelCalls.length, cancelsBeforeBg);

  // 3. Reopen & click 跳过此版本 while active -> IMMEDIATELY cancels, marks skipped, and closes dialog
  fireEvent.click(view.getByTestId("titlebar-update-pill"));
  const skipBtn = await waitFor(() => view.getByTestId("update-dialog-skip-btn") as HTMLButtonElement);
  assert.equal(skipBtn.disabled, false);
  fireEvent.click(skipBtn);
  assert.equal(view.queryByTestId("app-update-dialog"), null);
  assert.equal(cancelCalls.length, cancelsBeforeBg + 1);
  assert.deepEqual(skippedVersions, ["v0.1.4"]);
  view.unmount();

  // 4. Standalone mode: stalled download shows localized error + GitHub fallback link + Retry,
  //    and live host events update standalone progress readout cleanly.
  const standaloneView = render(
    <I18nProvider>
      <AppUpdateDialog
        open={true}
        update={sampleUpdate({ latest_version: "v0.1.3" })}
        onClose={() => {}}
        onSkipVersion={() => {}}
      />
    </I18nProvider>,
  );

  const standaloneDlBtn = await waitFor(
    () => {
      const btn = standaloneView.getByTestId("update-dialog-download-btn") as HTMLButtonElement;
      assert.equal(btn.disabled, false);
      return btn;
    },
    { timeout: 3000 },
  );
  fireEvent.click(standaloneDlBtn);
  await waitFor(() => assert.equal(downloadCalls, 1));
  await act(async () => {
    emitLocalDesktopHostEvent("app-update:download-progress", {
      version: "0.1.3",
      phase: "downloading",
      downloaded_bytes: 5_242_880,
      total_bytes: 10_485_760,
      bytes_per_second: 1_048_576,
    });
  });
  await waitFor(() => {
    const text = standaloneView.getByTestId("update-dialog-progress-text").textContent ?? "";
    assert.ok(text.includes("5.0 MB"), `expected 5.0 MB in readout, got: ${text}`);
    assert.ok(text.includes("50%"), `expected 50% in readout, got: ${text}`);
  });

  await act(async () => {
    rejectDownload(new Error("UPDATE_DOWNLOAD_STALLED: timed out"));
  });
  await waitFor(() => {
    const status = standaloneView.getByTestId("update-dialog-status");
    assert.ok(status.textContent?.includes("无响应"));
    assert.equal(standaloneView.getByTestId("update-dialog-download-btn").textContent, "重试");
  });
  fireEvent.click(standaloneView.getByTestId("update-dialog-manual-download-btn"));
  assert.deepEqual(openedUrls, ["https://github.com/hhanmj/EOStage/releases/tag/v0.2.0"]);
});

test("AppUpdateDialog renders mirror badge, failover notice, monotonic sequence filtering, and dual manual links", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  let rejectDownload!: (error: Error) => void;
  const openedUrls: string[] = [];
  const github = "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0";
  const gitcode = "https://gitcode.com/hhanmj/EOStage/releases/tag/v0.2.0";
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      downloadAndApplyAppUpdate: () => new Promise((_resolve, reject) => {
        rejectDownload = reject;
      }),
      openExternalUrl: async (url: string) => {
        openedUrls.push(url);
        return { ok: true, url };
      },
    },
  });
  const view = render(
    <I18nProvider>
      <AppUpdateDialog
        open
        update={sampleUpdate({ github_release_url: github, gitcode_release_url: gitcode })}
        onClose={() => {}}
      />
    </I18nProvider>
  );
  fireEvent.click(view.getByTestId("update-dialog-download-btn"));
  await waitFor(() => assert.equal(typeof rejectDownload, "function"));
  const emit = async (sequence: number, mirror: string, switching_from?: string) => {
    await act(async () => {
      emitLocalDesktopHostEvent("app-update:download-progress", {
        version: "0.2.0",
        phase: "downloading",
        downloaded_bytes: 2097152,
        total_bytes: 10485760,
        bytes_per_second: 1048576,
        speed_bytes_per_sec: 2097152,
        mirror,
        sequence,
        switching_from,
        switch_reason: switching_from ? "UPDATE_DOWNLOAD_STALLED" : undefined,
      });
    });
  };
  const badge = () => view.getByTestId("update-dialog-mirror-badge").textContent ?? "";
  await emit(2, "gitcode");
  assert.match(badge(), /GitCode/);
  assert.match(view.getByTestId("update-dialog-progress-text").textContent ?? "", /2[.]0 MB\/s/);
  await emit(3, "github", "gitcode");
  assert.match(badge(), /GitHub/);
  assert.match(view.getByTestId("update-dialog-mirror-switch").textContent ?? "", /GitCode.*GitHub/);
  await emit(2, "gitcode");
  assert.match(badge(), /GitHub/);
  await emit(4, "github");
  assert.ok(view.queryByTestId("update-dialog-mirror-switch"));
  await act(async () => {
    rejectDownload(new Error("UPDATE_DOWNLOAD_HTTP: 503"));
  });
  fireEvent.click(view.getByTestId("update-dialog-manual-gitcode-btn"));
  fireEvent.click(view.getByTestId("update-dialog-manual-download-btn"));
  await waitFor(() => assert.deepEqual(openedUrls, [gitcode, github]));
});

test("AppUpdateDialog displays structured error message, collapsible diagnostics, and one-click copy", async () => {
  const copiedPayloads: string[] = [];
  const prevClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        copiedPayloads.push(text);
      },
    },
  });

  try {
    const base = createWorkbenchTestDesktopShellBridge();
    registerTestDesktopShellBridge({
      ...base,
      application: {
        ...base.application,
        downloadAndApplyAppUpdate: async () => {
          throw {
            code: "UPDATE_INSTALLER_LOCKED_BY_AV",
            message_key: "application_service.invalid_request",
            update_error: {
              code: "UPDATE_INSTALLER_LOCKED_BY_AV",
              stage: "install",
              userHint: "安装程序被系统安全软件暂时占用",
              technicalDetail: "UPDATE_INSTALLER_LOCKED_BY_AV: os_error=Some(32)",
              mirror: "gitcode",
              proxyMode: "auto",
            },
          };
        },
      },
    });

    const view = render(
      <I18nProvider>
        <AppUpdateDialog
          open
          update={sampleUpdate({ latest_version: "0.2.9" })}
          onClose={() => {}}
          onSkipVersion={() => {}}
        />
      </I18nProvider>
    );

    fireEvent.click(view.getByTestId("update-dialog-download-btn"));

    const status = await waitFor(() => view.getByTestId("update-dialog-status"));
    assert.match(status.textContent ?? "", /安全软件暂时占用/);
    assert.ok(!(status.textContent ?? "").includes("下载或启动安装程序失败"));

    // Diagnostics panel is collapsed initially
    assert.equal(view.queryByTestId("update-dialog-diagnostics-panel"), null);

    // Toggle open
    const toggleBtn = view.getByTestId("update-dialog-diagnostics-toggle");
    assert.equal(toggleBtn.getAttribute("aria-expanded"), "false");
    fireEvent.click(toggleBtn);
    assert.equal(toggleBtn.getAttribute("aria-expanded"), "true");

    const panel = view.getByTestId("update-dialog-diagnostics-panel");
    assert.match(panel.textContent ?? "", /UPDATE_INSTALLER_LOCKED_BY_AV/);
    assert.match(panel.textContent ?? "", /install/);
    assert.match(panel.textContent ?? "", /gitcode/);
    assert.match(panel.textContent ?? "", /auto/);
    assert.match(
      view.getByTestId("update-dialog-diagnostics-detail").textContent ?? "",
      /os_error=Some\(32\)/
    );

    // One-click copy
    const copyBtn = view.getByTestId("update-dialog-diagnostics-copy");
    fireEvent.click(copyBtn);
    await waitFor(() => assert.equal(copiedPayloads.length, 1));
    assert.match(copiedPayloads[0], /Code: UPDATE_INSTALLER_LOCKED_BY_AV/);
    assert.match(copiedPayloads[0], /Stage: install/);
    assert.match(copiedPayloads[0], /Mirror: gitcode/);
    assert.match(copiedPayloads[0], /ProxyMode: auto/);
    assert.match(copyBtn.textContent ?? "", /已复制/);
  } finally {
    if (prevClipboard) {
      Object.defineProperty(navigator, "clipboard", prevClipboard);
    } else {
      delete (navigator as unknown as Record<string, unknown>).clipboard;
    }
  }
});

test("AppUpdateDialog shows visible clickable & copyable GitHub/GitCode Release URLs on error and handles clipboard errors safely", async () => {
  const copiedPayloads: string[] = [];
  const openedUrls: string[] = [];
  let shouldFailClipboard = false;
  const prevClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        if (shouldFailClipboard) {
          throw new Error("clipboard denied");
        }
        copiedPayloads.push(text);
      },
    },
  });

  try {
    const expectedGithubUrl = ["https:/", "github.com", "hhanmj", "EOStage", "releases", "tag", "v0.2.0"].join("/");
    const expectedGitcodeUrl = ["https:/", "gitcode.com", "hhanmj", "EOStage", "releases", "tag", "v0.2.0"].join("/");
    const base = createWorkbenchTestDesktopShellBridge();
    registerTestDesktopShellBridge({
      ...base,
      application: {
        ...base.application,
        openExternalUrl: async (url: string) => {
          openedUrls.push(url);
          return { ok: true, url };
        },
      },
    });

    const view = render(
      <I18nProvider>
        <AppUpdateDialog
          open={true}
          update={sampleUpdate({ latest_version: "v0.2.0" })}
          statusMessage={{
            kind: "error",
            version: "0.2.0",
            text: "下载连接超时，请检查网络后重试，或前往发布页手动下载。",
          }}
          onStartDownload={() => {}}
          onClose={() => {}}
          onSkipVersion={() => {}}
        />
      </I18nProvider>
    );

    const ghLink = view.getByTestId("update-dialog-release-url-github");
    const gcLink = view.getByTestId("update-dialog-release-url-gitcode");
    assert.equal(ghLink.textContent, expectedGithubUrl);
    assert.equal(gcLink.textContent, expectedGitcodeUrl);

    // Clicking either monospace URL opens the external release page
    fireEvent.click(ghLink);
    fireEvent.click(gcLink);
    assert.deepEqual(openedUrls, [expectedGithubUrl, expectedGitcodeUrl]);

    // One-click copy writes exact URL and shows brief copied feedback
    const ghCopyBtn = view.getByTestId("update-dialog-copy-url-github");
    const gcCopyBtn = view.getByTestId("update-dialog-copy-url-gitcode");
    fireEvent.click(ghCopyBtn);
    await waitFor(() => assert.equal(copiedPayloads.length, 1));
    assert.equal(copiedPayloads[0], expectedGithubUrl);
    assert.match(ghCopyBtn.textContent ?? "", /已复制/);

    fireEvent.click(gcCopyBtn);
    await waitFor(() => assert.equal(copiedPayloads.length, 2));
    assert.equal(copiedPayloads[1], expectedGitcodeUrl);
    assert.match(gcCopyBtn.textContent ?? "", /已复制/);

    // Clipboard failure never throws and never shows a false copied state
    shouldFailClipboard = true;
    fireEvent.click(ghCopyBtn);
    await new Promise((r) => setTimeout(r, 20));
    assert.equal(copiedPayloads.length, 2);
  } finally {
    if (prevClipboard) {
      Object.defineProperty(navigator, "clipboard", prevClipboard);
    } else {
      delete (navigator as unknown as Record<string, unknown>).clipboard;
    }
  }
});

test("AppUpdateDialog reveals slow-connect manual download escape hatch after threshold and clears it when downloading starts", async () => {
  const openedUrls: string[] = [];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      openExternalUrl: async (url: string) => {
        openedUrls.push(url);
        return { ok: true, url };
      },
    },
  });

  function SlowConnectHarness() {
    const [phase, setPhase] = useState<"connecting" | "downloading">("connecting");
    return (
      <I18nProvider>
        <AppUpdateDialog
          open={true}
          update={sampleUpdate({ latest_version: "v0.2.0" })}
          downloading={true}
          downloadingVersion="0.2.0"
          slowConnectThresholdMs={40}
          downloadProgress={{
            version: "0.2.0",
            phase,
            mirror: "gitcode",
            downloaded_bytes: phase === "downloading" ? 1_048_576 : 0,
            total_bytes: 10_485_760,
            bytes_per_second: phase === "downloading" ? 524_288 : null,
          }}
          onStartDownload={() => {}}
          onClose={() => {}}
          onSkipVersion={() => {}}
        />
        <button
          type="button"
          data-testid="switch-to-downloading"
          onClick={() => setPhase("downloading")}
        >
          downloading
        </button>
      </I18nProvider>
    );
  }

  const view = render(<SlowConnectHarness />);
  // Not visible immediately on mount
  assert.equal(view.queryByTestId("update-dialog-slow-connect-manual"), null);

  // Appears after slowConnectThresholdMs in connecting phase
  const strip = await waitFor(() => view.getByTestId("update-dialog-slow-connect-manual"), {
    timeout: 1000,
  });
  assert.ok(strip.textContent?.includes("连接较慢"));
  fireEvent.click(view.getByTestId("update-dialog-slow-connect-github"));
  fireEvent.click(view.getByTestId("update-dialog-slow-connect-gitcode"));
  assert.equal(openedUrls.length, 2);

  // Clears immediately once downloading bytes start flowing
  fireEvent.click(view.getByTestId("switch-to-downloading"));
  await waitFor(() => assert.equal(view.queryByTestId("update-dialog-slow-connect-manual"), null));
});

test("AppUpdateDialog resets slow-connect escape timer on mirror failover and attempt switch", async () => {
  function FailoverResetHarness() {
    const [mirror, setMirror] = useState<"gitcode" | "github">("gitcode");
    const [switchingFrom, setSwitchingFrom] = useState<"gitcode" | null>(null);
    const [attemptId, setAttemptId] = useState("att-1");
    return (
      <I18nProvider>
        <AppUpdateDialog
          open={true}
          update={sampleUpdate({ latest_version: "v0.2.0" })}
          downloading={true}
          downloadingVersion="0.2.0"
          slowConnectThresholdMs={80}
          downloadProgress={{
            version: "0.2.0",
            attempt_id: attemptId,
            phase: "connecting",
            mirror,
            switching_from: switchingFrom,
            downloaded_bytes: 0,
            total_bytes: 10_485_760,
            bytes_per_second: null,
          }}
          onStartDownload={() => {}}
          onClose={() => {}}
          onSkipVersion={() => {}}
        />
        <button
          type="button"
          data-testid="failover-to-github"
          onClick={() => {
            setMirror("github");
            setSwitchingFrom("gitcode");
          }}
        >
          failover
        </button>
        <button
          type="button"
          data-testid="new-attempt"
          onClick={() => setAttemptId("att-2")}
        >
          new-attempt
        </button>
      </I18nProvider>
    );
  }

  const view = render(<FailoverResetHarness />);
  assert.equal(view.queryByTestId("update-dialog-slow-connect-manual"), null);

  // Wait for slow-connect strip on primary gitcode mirror
  await waitFor(() => assert.ok(view.getByTestId("update-dialog-slow-connect-manual")), {
    timeout: 1000,
  });

  // Mirror failover gitcode -> github while staying in "connecting" must immediately hide strip
  fireEvent.click(view.getByTestId("failover-to-github"));
  assert.equal(view.queryByTestId("update-dialog-slow-connect-manual"), null);

  // Must remain hidden before the fresh 80ms window elapses
  await new Promise((r) => setTimeout(r, 25));
  assert.equal(view.queryByTestId("update-dialog-slow-connect-manual"), null);

  // Reappears once the fresh threshold elapses on github
  await waitFor(() => assert.ok(view.getByTestId("update-dialog-slow-connect-manual")), {
    timeout: 1000,
  });

  // Switching attempt_id while still in "connecting" also resets the timer cleanly
  fireEvent.click(view.getByTestId("new-attempt"));
  assert.equal(view.queryByTestId("update-dialog-slow-connect-manual"), null);
  await waitFor(() => assert.ok(view.getByTestId("update-dialog-slow-connect-manual")), {
    timeout: 1000,
  });
});
