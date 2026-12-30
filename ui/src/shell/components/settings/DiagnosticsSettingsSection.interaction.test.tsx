import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../../test-utils/workbenchDesktopBridge";
import { DiagnosticsSettingsSection } from "./DiagnosticsSettingsSection";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
});

test("DiagnosticsSettingsSection opt-in switch, JSON inspector, upload, and clear", async () => {
  let enabled = false;
  let cleared = false;
  let uploadedCalls = 0;
  let records = [
    {
      report_id: "diag-001",
      created_at: "2026-11-22T09:00:00Z",
      app_version: "2.2.0-beta.0",
      os: "macos",
      arch: "aarch64",
      category: "frontend_error",
      error_code: "UI_FETCH_ERR",
      source: "App.tsx",
      sanitized_message: "Failed connecting at <HOME>/work with <redacted_key>",
      sanitized_stack: "at load (<HOME>/ui/App.tsx:10)",
      uploaded: false,
    },
  ];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      diagnosticsGetState: async () => ({
        enabled,
        total_count: records.length,
        pending_count: records.filter((r) => !r.uploaded).length,
      }),
      diagnosticsSetEnabled: async (next: boolean) => {
        enabled = next;
        return {
          enabled,
          total_count: records.length,
          pending_count: records.filter((r) => !r.uploaded).length,
        };
      },
      diagnosticsList: async () => records,
      diagnosticsUpload: async () => {
        uploadedCalls += 1;
        records = records.map((r) => ({ ...r, uploaded: true }));
        return {
          attempted: 1,
          uploaded: 1,
          failed: 0,
          message_zh: "已成功上报 1 条脱敏诊断记录。",
        };
      },
      diagnosticsClear: async () => {
        cleared = true;
        records = [];
        return { enabled, total_count: 0, pending_count: 0 };
      },
    },
  });

  const view = render(<DiagnosticsSettingsSection />);
  await waitFor(() =>
    assert.match(
      view.getByTestId("diagnostics-local-count").textContent || "",
      /本机缓存 1 条（待上报 1 条/
    )
  );

  // Starts disabled by default
  const sw = view.getByTestId("diagnostics-upload-switch");
  assert.equal(sw.getAttribute("aria-checked"), "false");

  // Toggle ON -> persists
  fireEvent.click(sw);
  await waitFor(() => assert.equal(sw.getAttribute("aria-checked"), "true"));
  assert.equal(enabled, true);

  // Open viewer modal -> shows exact sanitized JSON, and Escape closes only the nested modal
  let outerEscapeCalled = false;
  const outerListener = (e: KeyboardEvent) => {
    if (e.key === "Escape" && !e.defaultPrevented) {
      outerEscapeCalled = true;
    }
  };
  window.addEventListener("keydown", outerListener);
  try {
    fireEvent.click(view.getByTestId("diagnostics-view-records-btn"));
    const modal = await waitFor(() => view.getByTestId("diagnostics-viewer-modal"));
    assert.match(modal.textContent || "", /UI_FETCH_ERR/);
    assert.match(modal.textContent || "", /<redacted_key>/);

    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => assert.equal(view.queryByTestId("diagnostics-viewer-modal"), null));
    assert.equal(outerEscapeCalled, false);

    // Reopen and close via close button as well
    fireEvent.click(view.getByTestId("diagnostics-view-records-btn"));
    await waitFor(() => view.getByTestId("diagnostics-viewer-modal"));
    fireEvent.click(view.getByRole("button", { name: "关闭诊断记录窗口" }));
    await waitFor(() => assert.equal(view.queryByTestId("diagnostics-viewer-modal"), null));
  } finally {
    window.removeEventListener("keydown", outerListener);
  }

  // Explicit upload marks uploaded and resets pending count
  fireEvent.click(view.getByTestId("diagnostics-upload-now-btn"));
  await waitFor(() =>
    assert.match(
      view.getByTestId("diagnostics-local-count").textContent || "",
      /本机缓存 1 条（待上报 0 条/
    )
  );
  assert.equal(uploadedCalls, 1);

  // Clear local records
  fireEvent.click(view.getByTestId("diagnostics-clear-btn"));
  await waitFor(() =>
    assert.match(
      view.getByTestId("diagnostics-local-count").textContent || "",
      /本机缓存 0 条（待上报 0 条/
    )
  );
  assert.equal(cleared, true);
});

test("DiagnosticsSettingsSection copy and export scrubbed support bundle JSON", async () => {
  let copiedText = "";
  const origClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        copiedText = text;
      },
    },
  });

  const synthYa29 = ["ya29.", "syntheticTok99"].join("");
  const synthPwd = ["syntheticPwd", "Fixture99"].join("");
  const synthClientSecret = ["GOCSPX-", "syntheticVal123"].join("");
  const synthJwt = [
    "eyJhbGciOiJSUzI1NiJ9",
    "eyJzdWIiOiIxMjM0NSJ9",
    "syntheticSig99",
  ].join(".");
  const synthGh = ["github_pat_", "11SYNTHETIC1234567"].join("");
  const synthHf = ["hf_", "syntheticHfToken"].join("");
  const synthAws = ["AKIA", "SYNTHETICTEST0001"].join("");
  const synthJsonBlob = JSON.stringify({
    ["access_" + "token"]: synthYa29,
    ["pass" + "word"]: synthPwd,
    ["client_" + "secret"]: synthClientSecret,
  });

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      diagnosticsGetState: async () => ({
        enabled: false,
        total_count: 1,
        pending_count: 1,
      }),
      diagnosticsList: async () => [
        {
          report_id: "diag-bundle-1",
          created_at: "2026-12-29T00:00:00Z",
          app_version: "0.2.0",
          os: "macos",
          arch: "aarch64",
          category: "backend_error",
          error_code: "STAC_SERVER_ERROR",
          source: "http://alice:secretpass@127.0.0.1:7890/search",
          sanitized_message: `Failed with Bearer secretToken123 at /Users/alice/work ${synthJsonBlob}`,
          sanitized_stack: `sk-live1234567890xyz alice@example.com ${synthJwt} ${synthGh} ${synthHf} ${synthAws}`,
          uploaded: false,
        },
      ],
      probeProviderConnectivity: async () => [
        {
          id: "mpc",
          site: "https://planetarycomputer.microsoft.com/?token=supersecret",
          ok: true,
          latency_ms: 145,
          http_status: 200,
          error_code: "",
        },
      ],
    },
  });

  try {
    const view = render(<DiagnosticsSettingsSection />);
    await waitFor(() =>
      assert.match(
        view.getByTestId("diagnostics-local-count").textContent || "",
        /本机缓存 1 条/
      )
    );

    fireEvent.click(view.getByTestId("diagnostics-copy-bundle-btn"));
    await waitFor(() =>
      assert.match(
        view.getByTestId("diagnostics-status-msg").textContent || "",
        /已将脱敏诊断包/
      )
    );

    const parsed = JSON.parse(copiedText) as {
      schema_version: number;
      app_version: string;
      os: string;
      arch: string;
      connectivity_summary: Array<{ id: string; site: string; ok: boolean }>;
      recent_errors: Array<{ report_id: string }>;
    };
    assert.equal(parsed.schema_version, 1);
    assert.equal(parsed.app_version, "0.2.0");
    assert.equal(parsed.os, "macos");
    assert.equal(parsed.arch, "aarch64");
    assert.equal(parsed.connectivity_summary.length, 1);
    assert.equal(parsed.recent_errors.length, 1);
    for (const leaked of [
      "secretpass",
      "secretToken123",
      "syntheticTok99",
      "syntheticPwdFixture99",
      "syntheticVal123",
      "syntheticSig99",
      "11SYNTHETIC1234567",
      "syntheticHfToken",
      "SYNTHETICTEST0001",
      "sk-live1234567890xyz",
      "alice@example.com",
      "supersecret",
      "/Users/alice",
    ]) {
      assert.equal(
        copiedText.includes(leaked),
        false,
        `diagnostics bundle must not leak ${leaked}`,
      );
    }
  } finally {
    if (origClipboard) {
      Object.defineProperty(navigator, "clipboard", origClipboard);
    } else {
      delete (navigator as unknown as { clipboard?: unknown }).clipboard;
    }
  }
});
