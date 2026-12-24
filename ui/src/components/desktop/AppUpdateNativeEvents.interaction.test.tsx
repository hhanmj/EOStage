import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import React from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider } from "@/i18n";
import { registerTestDesktopShellBridge, clearTestDesktopShellBridge } from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import { AppUpdateDialog } from "./AppUpdateDialog";

// Exercise the native listen path, including the shipped ACL, rather than the
// CustomEvent shortcut (which cannot reproduce denied native subscriptions).
for (const capability of ["production", "development"]) {
  test(`${capability} native update events reach the dialog through download, failover, verification and handoff`, async () => {
    const acl = JSON.parse(readFileSync(new URL(`../../../../src-tauri/capabilities/${capability}.json`, import.meta.url), "utf8"));
    const callbacks = new Map<number, (event: unknown) => void>();
    let nativeHandler: number | undefined;
    let unlistenCalls = 0;
    let resolveInstall!: (value: unknown) => void;
    let attemptId = "";
    const nativeWindow = window as unknown as Record<string, unknown>;
    nativeWindow.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
    nativeWindow.__TAURI_INTERNALS__ = {
      transformCallback: (callback: (event: unknown) => void) => {
        const id = callbacks.size + 1;
        callbacks.set(id, callback);
        return id;
      },
      invoke: async (command: string, args: { event: string; handler: number }) => {
        const permission = command === "plugin:event|listen" ? "core:event:allow-listen" : "core:event:allow-unlisten";
        if (!acl.permissions.includes(permission)) throw new Error(`denied: ${permission}`);
        if (command === "plugin:event|unlisten") unlistenCalls += 1;
        if (command === "plugin:event|listen" && args.event === "app-update:download-progress") nativeHandler = args.handler;
        return 1;
      },
    };
    const base = createWorkbenchTestDesktopShellBridge();
    registerTestDesktopShellBridge({ ...base, application: { ...base.application,
      downloadAndApplyAppUpdate: (request) => {
        attemptId = request.attempt_id ?? "";
        return new Promise((resolve) => { resolveInstall = resolve; }) as ReturnType<typeof base.application.downloadAndApplyAppUpdate>;
      },
    } });
    const view = render(<I18nProvider><AppUpdateDialog open update={{
      current_version: "0.1.4", latest_version: "v0.2.0", has_update: true,
      release_url: "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0", release_notes: "",
      installer_asset_name: "EOStage_0.2.0_aarch64.dmg", installer_download_url: "https://github.com/hhanmj/EOStage/releases/download/v0.2.0/EOStage_0.2.0_aarch64.dmg",
      installer_sha256: "a".repeat(64), install_strategy: "macos_installer", checked_at: "", status: "update_available", message_zh: "",
    }} onClose={() => {}} /></I18nProvider>);
    try {
      fireEvent.click(view.getByTestId("update-dialog-download-btn"));
      await waitFor(() => assert.ok(attemptId));
      assert.ok(nativeHandler !== undefined, "native listener must be authorized by the shipped capability");
      const emit = async (sequence: number, phase: string, mirror = "gitcode", switching_from?: string) => {
        await act(async () => callbacks.get(nativeHandler!)!({ event: "app-update:download-progress", id: 1, payload: {
          version: "0.2.0", attempt_id: attemptId, sequence, phase, mirror,
          downloaded_bytes: 5_242_880, total_bytes: 10_485_760, speed_bytes_per_sec: 1_048_576,
          switching_from,
        } }));
      };
      await emit(1, "connecting");
      await emit(2, "downloading");
      assert.match(view.getByTestId("update-dialog-progress-text").textContent ?? "", /5.0 MB.*10.0 MB.*50%.*1.0 MB\/s/);
      assert.match(view.getByTestId("update-dialog-mirror-badge").textContent ?? "", /GitCode/);
      await emit(3, "connecting", "github", "gitcode");
      await emit(4, "downloading", "github");
      assert.match(view.getByTestId("update-dialog-mirror-switch").textContent ?? "", /GitCode.*GitHub/);
      await emit(2, "connecting");
      assert.match(view.getByTestId("update-dialog-progress-text").textContent ?? "", /50%/);
      await emit(5, "verifying", "github");
      assert.match(view.getByTestId("update-dialog-progress-text").textContent ?? "", /SHA-256/);
      await emit(6, "installing", "github");
      await act(async () => resolveInstall({ downloaded_path: "/tmp/update.dmg", sha256: "a".repeat(64), size_bytes: 10_485_760, launched: true, install_strategy: "macos_installer", message_zh: "" }));
      await waitFor(() => assert.match(view.getByTestId("update-dialog-status").textContent ?? "", /已打开安装包/));
    } finally {
      // Also settle the download on an assertion failure so module state cannot
      // leak an in-flight attempt into the next capability's test.
      if (resolveInstall) await act(async () => resolveInstall({ downloaded_path: "", sha256: "", size_bytes: 0, launched: false, install_strategy: "macos_installer", message_zh: "" }));
      cleanup();
      await Promise.resolve();
      if (nativeHandler !== undefined) assert.equal(unlistenCalls, 1);
      delete nativeWindow.__TAURI_EVENT_PLUGIN_INTERNALS__;
      clearTestDesktopShellBridge();
      delete nativeWindow.__TAURI_INTERNALS__;
    }
  });
}
