import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import type { AcpDiscoveredAdapter, AcpProbeAdapterResponse } from "@/lib/acpClient";
import { clearCachedAcpProbeResults } from "@/lib/acpConfig";
import { LocalAcpAgentsSection } from "./LocalAcpAgentsSection";

test.afterEach(() => {
  cleanup();
  window.localStorage.clear();
  clearCachedAcpProbeResults();
});

test("LocalAcpAgentsSection renders 4 presets with statuses, probes handshake, validates override, and manages custom entry", async () => {
  let scanCount = 0;
  let probeCalledWith: string | null = null;

  const discoverFn = async (): Promise<AcpDiscoveredAdapter[]> => {
    scanCount += 1;
    return [
      {
        adapterId: "gemini_cli",
        displayName: "Gemini CLI",
        status: "ready",
        executable: "/opt/homebrew/bin/gemini",
        args: ["--acp"],
      },
      {
        adapterId: "claude_code",
        displayName: "Claude Code",
        status: "auth_required",
        executable: "/opt/homebrew/bin/claude-agent-acp",
        args: [],
        detail: "Sign in required",
      },
      {
        adapterId: "codex_cli",
        displayName: "Codex CLI",
        status: "missing_adapter",
        args: [],
        detail: "Missing codex-acp",
      },
      {
        adapterId: "open_code",
        displayName: "OpenCode",
        status: "not_installed",
        args: [],
      },
    ];
  };

  const probeFn = async (req: { adapterId: string }): Promise<AcpProbeAdapterResponse> => {
    probeCalledWith = req.adapterId;
    return {
      adapterId: "gemini_cli",
      status: "ready",
      latencyMs: 37,
      protocolVersion: 1,
      agentName: "gemini-cli",
      supportsHttpMcp: false,
      supportsSseMcp: false,
      resolvedExecutable: "/opt/homebrew/bin/gemini",
      resolvedArgs: ["--acp"],
    };
  };

  const view = render(
    <LocalAcpAgentsSection
      forceDesktop
      discoverFn={discoverFn}
      probeFn={probeFn}
    />,
  );

  await waitFor(() => {
    assert.equal(view.getByTestId("acp-status-dot-gemini_cli").getAttribute("data-status"), "ready");
  });
  assert.equal(view.getByTestId("acp-status-dot-claude_code").getAttribute("data-status"), "auth_required");
  assert.equal(view.getByTestId("acp-status-dot-codex_cli").getAttribute("data-status"), "missing_adapter");
  assert.equal(view.getByTestId("acp-status-dot-open_code").getAttribute("data-status"), "not_installed");
  assert.ok(scanCount >= 1);

  // Rescan triggers discovery again
  fireEvent.click(view.getByTestId("acp-rescan-btn"));
  await waitFor(() => assert.ok(scanCount >= 2));

  // Handshake probe updates status detail
  fireEvent.click(view.getByTestId("acp-probe-btn-gemini_cli"));
  await waitFor(() => assert.equal(probeCalledWith, "gemini_cli"));
  await waitFor(() => {
    assert.ok(view.getByTestId("acp-adapter-row-gemini_cli").textContent?.includes("ACP v1"));
    assert.ok(view.getByTestId("acp-adapter-row-gemini_cli").textContent?.includes("37 ms"));
  });

  // Path override rejects relative path, rejects .. traversal, and accepts absolute path
  fireEvent.click(view.getByTestId("acp-expand-gemini_cli"));
  const overrideInput = view.getByTestId("acp-override-input-gemini_cli") as HTMLInputElement;
  fireEvent.change(overrideInput, { target: { value: "./bad-relative" } });
  fireEvent.click(view.getByTestId("acp-save-override-gemini_cli"));
  assert.ok(view.getByRole("alert"));

  fireEvent.change(overrideInput, { target: { value: "/opt/homebrew/../bin/gemini" } });
  fireEvent.click(view.getByTestId("acp-save-override-gemini_cli"));
  assert.ok(view.getByRole("alert").textContent?.includes(".."));

  fireEvent.change(overrideInput, { target: { value: "/opt/homebrew/bin/gemini-custom" } });
  fireEvent.click(view.getByTestId("acp-save-override-gemini_cli"));
  assert.ok(window.localStorage.getItem("eostage.acp.config.v1")?.includes("/opt/homebrew/bin/gemini-custom"));
  assert.equal(overrideInput.value, "/opt/homebrew/bin/gemini-custom");

  // Custom ACP adapter add and remove
  fireEvent.click(view.getByTestId("acp-add-custom-toggle"));
  fireEvent.change(view.getByTestId("acp-custom-name-input"), { target: { value: "Lab ACP" } });
  fireEvent.change(view.getByTestId("acp-custom-exe-input"), { target: { value: "/usr/local/bin/lab-acp" } });
  fireEvent.change(view.getByTestId("acp-custom-args-input"), { target: { value: "--acp" } });
  fireEvent.click(view.getByTestId("acp-custom-save-btn"));

  await waitFor(() => {
    assert.ok(view.container.textContent?.includes("Lab ACP"));
  });
  const deleteBtn = view.container.querySelector('[data-testid^="acp-delete-custom-"]') as HTMLButtonElement;
  assert.ok(deleteBtn);
  fireEvent.click(deleteBtn);
  await waitFor(() => {
    assert.equal(view.container.textContent?.includes("Lab ACP"), false);
  });

  // Zero hand-drawn SVGs
  for (const svg of Array.from(view.container.querySelectorAll("svg"))) {
    assert.ok(svg.classList.contains("lucide"), "All icons must come from lucide-react");
  }
});

test("[E2E Visual P1 #2] LocalAcpAgentsSection deduplicates missing_adapter install command, shows localized copy, and disables probe without override", async () => {
  const codexInstallCmd = "npm i -g @agentclientprotocol/codex-acp";
  const discoverFn = async (): Promise<AcpDiscoveredAdapter[]> => [
    {
      adapterId: "gemini_cli",
      displayName: "Gemini CLI",
      status: "not_installed",
      args: [],
    },
    {
      adapterId: "claude_code",
      displayName: "Claude Code",
      status: "not_installed",
      args: [],
    },
    {
      adapterId: "codex_cli",
      displayName: "Codex CLI",
      status: "missing_adapter",
      args: [],
      detail: codexInstallCmd,
    },
    {
      adapterId: "open_code",
      displayName: "OpenCode",
      status: "not_installed",
      args: [],
    },
  ];

  const view = render(<LocalAcpAgentsSection forceDesktop discoverFn={discoverFn} />);
  await waitFor(() => {
    assert.equal(view.getByTestId("acp-status-dot-codex_cli").getAttribute("data-status"), "missing_adapter");
  });

  const codexRow = view.getByTestId("acp-adapter-row-codex_cli");
  const rowText = codexRow.textContent ?? "";
  const occurrences = rowText.split(codexInstallCmd).length - 1;
  assert.equal(occurrences, 1, `expected install command exactly once, found ${occurrences} in: ${rowText}`);
  assert.ok(
    rowText.includes("检测到主 CLI，但缺少 ACP 适配器。"),
    `expected localized statusMissingAdapter text in: ${rowText}`,
  );

  const probeBtn = view.getByTestId("acp-probe-btn-codex_cli") as HTMLButtonElement;
  assert.equal(probeBtn.disabled, true, "probe button must be disabled for missing_adapter without executable override");
  assert.ok(
    (probeBtn.getAttribute("title") ?? "").includes("检测到主 CLI，但缺少 ACP 适配器。"),
    "disabled probe button should carry localized status tooltip",
  );
});
