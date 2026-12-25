import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { act, waitFor } from "@testing-library/react";
import { AboutEOStageModal } from "./AboutEOStageModal";
import { SettingsModal } from "@/components/SettingsModal";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import { I18nProvider } from "@/i18n";

const hooks = registerHooks({
  load(url, context, nextLoad) {
    if (url.endsWith("/DesktopAgentWorkbench.tsx")) {
      const source = `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
      return {
        format: "module",
        shortCircuit: true,
        source: transformSync(source, { loader: "tsx", format: "esm" }).code,
      };
    }
    return nextLoad(url, context);
  },
});
const { DesktopActivityRail } = await import("./DesktopActivityRail");
hooks.deregister();

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  window.localStorage.clear();
});

test("AboutEOStageModal opens from ? button in both expanded and collapsed rail, keeps privacy-compliant explicit update check, and preserves onboarding replay", async () => {
  let updateChecks = 0;
  let replayClicks = 0;
  let welcomeClicks = 0;
  const openedUrls: string[] = [];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      checkAppUpdate: async () => {
        updateChecks += 1;
        return {
          current_version: "0.1.4",
          latest_version: "v0.2.0",
          has_update: true,
          release_url: "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
          release_notes: "New features",
          checked_at: "2026-11-30T09:00:00Z",
          status: "update_available",
          message_zh: "发现新版本 v0.2.0（当前 0.1.4），可前往下载安装。",
        };
      },
      openExternalUrl: async (url: string) => {
        openedUrls.push(url);
        return { ok: true, url };
      },
    },
  });

  // 1. Expanded rail -> ? button opens About modal, update check is NOT called automatically
  const view = render(
    <I18nProvider>
      <div className="sp-modern">
        <DesktopActivityRail
          activeRoute="chat"
          onNavigate={() => {}}
          sidebarCollapsed={false}
          onReplayOnboarding={() => {
            replayClicks += 1;
          }}
          onReplayWelcome={() => {
            welcomeClicks += 1;
          }}
        />
      </div>
    </I18nProvider>
  );

  const helpBtn = view.getByRole("button", { name: "快捷键与帮助" });
  fireEvent.click(helpBtn);
  const modal = await waitFor(() => view.getByTestId("about-eostage-modal"));
  assert.ok(modal);
  assert.equal(updateChecks, 0, "PRIV-REG-001: opening About modal must NOT auto-check updates");

  // Onboarding replay button immediately visible and functional (run_full_e2e_audit M0)
  const replayBtn = view.getByTestId("rail-replay-onboarding-btn");
  assert.ok(replayBtn);
  assert.equal(replayBtn.textContent, "操作引导");
  assert.equal(modal.className.includes("z-[1250]"), true, "About modal must inherit ModalOverlay z-[1250] inside .sp-modern");
  assert.equal(modal.className.includes("z-50"), false, "About modal must not override ModalOverlay with z-50");
  assert.equal(modal.className.includes("bg-black/45"), true, "About modal must inherit ModalOverlay light backdrop");
  assert.equal(modal.className.includes("dark:bg-black/65"), true, "About modal must inherit ModalOverlay dark backdrop");
  assert.equal(modal.className.includes("bg-black/35"), false, "About modal must not override with bg-black/35");

  // Explicit check update
  fireEvent.click(view.getByTestId("about-check-update-btn"));
  await waitFor(() => assert.equal(updateChecks, 1));
  assert.match(view.getByTestId("about-update-status").textContent || "", /v0\.2\.0/);

  // Auto-update opt-in checkbox was relocated out of AboutEOStageModal into General Settings
  assert.equal(view.queryByTestId("about-auto-update-checkbox") === null, true);

  // Shortcuts toggle
  assert.equal(view.queryByTestId("about-shortcuts-list"), null);
  fireEvent.click(view.getByTestId("about-toggle-shortcuts-btn"));
  assert.ok(view.getByTestId("about-shortcuts-list"));

  // Official horizontal brand logo is rendered cleanly without legacy InSAR-only tagline
  const iconImg = view.getByTestId("about-real-app-icon") as HTMLImageElement;
  assert.ok(iconImg.getAttribute("src")?.includes("/app-logo."));
  assert.ok(!modal.textContent?.includes("开源遥感与 InSAR 智能工作台"));

  // Legal & Contact QR views + back button
  fireEvent.click(view.getByTestId("about-open-terms-btn"));
  assert.ok(view.getByTestId("about-terms-view"));
  fireEvent.click(view.getByTestId("about-back-btn"));
  fireEvent.click(view.getByTestId("about-open-privacy-btn"));
  assert.ok(view.getByTestId("about-privacy-view"));
  fireEvent.click(view.getByTestId("about-back-btn"));

  fireEvent.click(view.getByTestId("about-contact-btn"));
  const contactView = view.getByTestId("about-contact-view");
  const qrImg = contactView.querySelector("img");
  assert.ok(qrImg?.getAttribute("src")?.includes("/contact/wechat_story.jpg"));
  fireEvent.click(view.getByTestId("about-back-btn"));

  // Quick tiles open author GitHub profile, repository, and GitHub Issues
  assert.ok(!modal.textContent?.includes("即将开放"));
  assert.ok(!modal.textContent?.includes("即将公开"));
  fireEvent.click(view.getByTestId("about-author-btn"));
  fireEvent.click(view.getByTestId("about-github-btn"));
  fireEvent.click(view.getByTestId("about-open-feedback-btn"));
  await waitFor(() => assert.equal(openedUrls.length, 3));
  assert.deepEqual(openedUrls, [
    "https://github.com/hhanmj",
    "https://github.com/hhanmj/EOStage",
    "https://github.com/hhanmj/EOStage/issues",
  ]);

  // Welcome page replay button sits beside onboarding replay and invokes handler
  const welcomeBtn = view.getByTestId("rail-replay-welcome-btn");
  assert.ok(welcomeBtn);
  fireEvent.click(welcomeBtn);
  assert.equal(welcomeClicks, 1);
  assert.equal(view.queryByTestId("about-eostage-modal"), null);

  // Re-open and test Replay onboarding closes modal and invokes handler
  fireEvent.click(helpBtn);
  await waitFor(() => assert.ok(view.getByTestId("about-eostage-modal")));
  fireEvent.click(view.getByTestId("rail-replay-onboarding-btn"));
  assert.equal(replayClicks, 1);
  assert.equal(view.queryByTestId("about-eostage-modal"), null);
  view.unmount();

  // 2. Collapsed rail -> ? button is STILL present and opens About modal cleanly
  const collapsedView = render(
    <I18nProvider>
      <DesktopActivityRail
        activeRoute="chat"
        onNavigate={() => {}}
        sidebarCollapsed={true}
        onReplayOnboarding={() => {}}
      />
    </I18nProvider>
  );
  const collapsedHelpBtn = collapsedView.getByRole("button", { name: "快捷键与帮助" });
  fireEvent.click(collapsedHelpBtn);
  await waitFor(() => assert.ok(collapsedView.getByTestId("about-eostage-modal")));
});

test("AboutEOStageModal invalidates in-flight update checks across close and reopen", async () => {
  let resolveStaleCheck!: (val: {
    current_version: string;
    latest_version: string | null;
    has_update: boolean;
    release_url: string | null;
    release_notes: string | null;
    checked_at: string;
    status: string;
    message_zh: string;
  }) => void;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      checkAppUpdate: () =>
        new Promise((resolve) => {
          resolveStaleCheck = resolve;
        }),
    },
  });

  function Harness() {
    const [open, setOpen] = React.useState(true);
    return (
      <I18nProvider>
        <button type="button" data-testid="toggle-about" onClick={() => setOpen((prev) => !prev)}>
          toggle
        </button>
        <AboutEOStageModal open={open} onClose={() => setOpen(false)} />
      </I18nProvider>
    );
  }

  const view = render(<Harness />);
  fireEvent.click(view.getByTestId("about-check-update-btn"));
  // Close and reopen while check is still in flight
  fireEvent.click(view.getByTestId("toggle-about"));
  assert.equal(view.queryByTestId("about-eostage-modal"), null);
  fireEvent.click(view.getByTestId("toggle-about"));
  await waitFor(() => assert.ok(view.getByTestId("about-eostage-modal")));

  await act(async () => {
    resolveStaleCheck({
      current_version: "0.1.4",
      latest_version: "v9.9.9",
      has_update: true,
      release_url: "https://github.com/hhanmj/EOStage/releases/tag/v9.9.9",
      release_notes: null,
      checked_at: "2026-11-30T10:00:00Z",
      status: "update_available",
      message_zh: "STALE_CHECK_SHOULD_NOT_APPEAR",
    });
  });

  assert.equal(view.queryByTestId("about-update-status"), null);
});

test("AboutEOStageModal ignores explicit { stale: true } coordinated check result without mutating state", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge(base);

  const view = render(
    <I18nProvider>
      <AboutEOStageModal
        open={true}
        onClose={() => {}}
        onCheckAppUpdate={async () => ({ stale: true })}
      />
    </I18nProvider>
  );

  await act(async () => {
    fireEvent.click(view.getByTestId("about-check-update-btn"));
  });

  // { stale: true } restores idle state cleanly (neither stuck checking nor showing updateUnsupported)
  assert.equal(view.queryByTestId("about-update-status"), null);
});

test("SettingsModal General Settings hosts decoupled auto-check (default ON) and auto-download (default OFF) switches across locales", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge(base);
  window.localStorage.removeItem("eostage.update.autoCheck.v1");
  window.localStorage.removeItem("eostage.update.autoDownloadInstall.v1");

  const view = render(
    <I18nProvider>
      <SettingsModal open={true} onClose={() => {}} initialCategory="appearance" />
    </I18nProvider>,
  );

  const section = await view.findByTestId("update-settings-section");
  assert.ok(section);
  const autoCheckSwitch = view.getByTestId("settings-auto-check-updates-switch");
  assert.equal(autoCheckSwitch.getAttribute("aria-checked"), "true");
  assert.ok(section.textContent?.includes("自动检查更新"));

  const autoDownloadSwitch = view.getByTestId("settings-auto-update-switch");
  assert.equal(autoDownloadSwitch.getAttribute("aria-checked"), "false");
  assert.ok(section.textContent?.includes("自动下载并安装更新"));

  fireEvent.click(autoCheckSwitch);
  assert.equal(autoCheckSwitch.getAttribute("aria-checked"), "false");
  assert.equal(window.localStorage.getItem("eostage.update.autoCheck.v1"), "0");
  // Toggling auto-check must leave auto-download unaffected
  assert.equal(autoDownloadSwitch.getAttribute("aria-checked"), "false");

  fireEvent.click(autoCheckSwitch);
  assert.equal(autoCheckSwitch.getAttribute("aria-checked"), "true");
  assert.equal(window.localStorage.getItem("eostage.update.autoCheck.v1"), "1");

  fireEvent.click(autoDownloadSwitch);
  assert.equal(autoDownloadSwitch.getAttribute("aria-checked"), "true");
  assert.equal(window.localStorage.getItem("eostage.update.autoDownloadInstall.v1"), "1");

  fireEvent.click(autoDownloadSwitch);
  assert.equal(autoDownloadSwitch.getAttribute("aria-checked"), "false");
  assert.equal(window.localStorage.getItem("eostage.update.autoDownloadInstall.v1"), "0");
});

test("AboutEOStageModal renders one-click download button when an update is found and closes to start update", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge(base);

  const startedUpdates: string[] = [];
  let closed = 0;
  const mockResult = {
    current_version: "0.1.4",
    latest_version: "v0.2.0-beta.1",
    has_update: true,
    release_url: "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0-beta.1",
    release_notes: "Highlights",
    checked_at: "2026-11-30T09:00:00Z",
    status: "update_available",
    message_zh: "发现新版本 v0.2.0-beta.1",
  };

  const view = render(
    <I18nProvider>
      <AboutEOStageModal
        open={true}
        onClose={() => {
          closed += 1;
        }}
        onCheckAppUpdate={async () => mockResult}
        onStartUpdate={(res) => {
          startedUpdates.push(String(res.latest_version ?? ""));
        }}
      />
    </I18nProvider>,
  );

  fireEvent.click(view.getByTestId("about-check-update-btn"));
  const downloadBtn = await view.findByTestId("about-download-update-btn");
  assert.ok(downloadBtn !== null);

  fireEvent.click(downloadBtn);
  assert.equal(closed, 1);
  assert.deepEqual(startedUpdates, ["v0.2.0-beta.1"]);
});

test("AboutEOStageModal reserves a fixed-height update status slot for zero CLS across idle, checking, up-to-date, available, and error states", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge(base);

  let resolveCheck!: (val: {
    current_version: string;
    latest_version: string | null;
    has_update: boolean;
    release_url: string | null;
    release_notes: string | null;
    checked_at: string;
    status: string;
    message_zh: string;
  }) => void;
  let rejectCheck!: (err: Error) => void;
  let callIndex = 0;

  const view = render(
    <I18nProvider>
      <AboutEOStageModal
        open={true}
        onClose={() => {}}
        onCheckAppUpdate={() => {
          callIndex += 1;
          if (callIndex === 1) {
            return new Promise((resolve) => {
              resolveCheck = resolve;
            });
          }
          if (callIndex === 2) {
            return Promise.resolve({
              current_version: "0.1.4",
              latest_version: "v0.2.0",
              has_update: true,
              release_url: "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
              release_notes: "Notes",
              checked_at: "2026-12-18T10:00:00Z",
              status: "update_available",
              message_zh: "发现新版本 v0.2.0",
            });
          }
          return new Promise((_resolve, reject) => {
            rejectCheck = reject;
          });
        }}
      />
    </I18nProvider>,
  );

  const headerCard = view.getByTestId("about-header-card");
  const slot = view.getByTestId("about-update-status-slot");
  const actionGrid = view.getByTestId("about-action-grid");
  assert.equal(headerCard.contains(slot), true);
  assert.equal(headerCard.nextElementSibling === actionGrid, true);
  assert.ok(slot.className.includes("h-10"));
  assert.ok(slot.className.includes("min-h-[40px]"));
  assert.ok(slot.className.includes("border-t"));
  assert.equal(view.queryByTestId("about-update-status") === null, true);
  const idleHint = view.getByTestId("about-update-idle-hint");
  assert.equal(idleHint.textContent, "点击右上角「检查更新」检测新版本");

  // checking state keeps exact same slot node & classes
  fireEvent.click(view.getByTestId("about-check-update-btn"));
  assert.ok(view.getByTestId("about-update-status-slot") === slot);
  assert.ok(slot.className.includes("h-10"));
  assert.equal(headerCard.nextElementSibling === actionGrid, true);

  // up_to_date state
  await act(async () => {
    resolveCheck({
      current_version: "0.1.4",
      latest_version: "v0.1.4",
      has_update: false,
      release_url: null,
      release_notes: null,
      checked_at: "2026-12-18T10:00:00Z",
      status: "up_to_date",
      message_zh: "当前已是最新版本 v0.1.4",
    });
  });
  await waitFor(() => assert.ok(view.getByTestId("about-update-status") !== null));
  assert.ok(view.getByTestId("about-update-status-slot") === slot);
  assert.ok(slot.className.includes("h-10"));
  assert.equal(headerCard.nextElementSibling === actionGrid, true);

  // update_available state with long message keeps ALL action buttons unclipped
  fireEvent.click(view.getByTestId("about-check-update-btn"));
  const dlBtn = await view.findByTestId("about-download-update-btn");
  assert.ok(view.getByTestId("about-update-status-slot") === slot);
  assert.ok(slot.className.includes("h-10"));
  assert.ok(slot.className.includes("min-w-0"));
  assert.equal(headerCard.nextElementSibling === actionGrid, true);
  const statusBar = view.getByTestId("about-update-status");
  assert.ok(statusBar.className.includes("min-w-0"));
  assert.equal(statusBar.className.includes("overflow-hidden"), false);
  const msgSpan = statusBar.querySelector("span") as HTMLElement;
  assert.ok(msgSpan.className.includes("min-w-0"));
  assert.ok(msgSpan.className.includes("flex-1"));
  assert.ok(msgSpan.className.includes("truncate"));
  const statusButtons = Array.from(statusBar.querySelectorAll("button"));
  assert.equal(statusButtons.length, 2);
  for (const btn of statusButtons) {
    assert.ok(btn.className.includes("shrink-0"), `button missing shrink-0: ${btn.className}`);
    assert.ok(btn.className.includes("whitespace-nowrap"), `button missing whitespace-nowrap: ${btn.className}`);
  }
  assert.ok(dlBtn.className.includes("shrink-0"));
  assert.ok(dlBtn.className.includes("whitespace-nowrap"));

  // error state
  fireEvent.click(view.getByTestId("about-check-update-btn"));
  await act(async () => {
    rejectCheck(new Error("network offline"));
  });
  await waitFor(() =>
    assert.match(view.getByTestId("about-update-status").textContent || "", /检查|失败|离线|重试/),
  );
  assert.ok(view.getByTestId("about-update-status-slot") === slot);
  assert.ok(slot.className.includes("h-10"));
  assert.equal(headerCard.nextElementSibling === actionGrid, true);
  const errStatusBar = view.getByTestId("about-update-status");
  const errMsgSpan = errStatusBar.querySelector("span") as HTMLElement;
  assert.ok(errMsgSpan.className.includes("min-w-0"));
  assert.ok(errMsgSpan.className.includes("flex-1"));
  assert.ok(errMsgSpan.className.includes("truncate"));
  for (const btn of Array.from(errStatusBar.querySelectorAll("button"))) {
    assert.ok(btn.className.includes("shrink-0"));
    assert.ok(btn.className.includes("whitespace-nowrap"));
  }
});
