import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import type {
  AcpDiscoveredAdapter,
  AcpExternalMcpConfigResponse,
  AcpInstallAdapterRequest,
  AcpInstallAdapterResponse,
  AcpInstallProgressEvent,
  AcpProbeAdapterResponse,
} from "@/lib/acpClient";
import {
  clearCachedAcpProbeResults,
  getCachedAcpProbeResults,
  recordAcpProbeResult,
  subscribeAcpConfigChanged,
} from "@/lib/acpConfig";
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
    rowText.includes("检测到主 CLI，但缺少 ACP 适配器"),
    `expected localized statusMissingAdapter text in: ${rowText}`,
  );
  assert.equal(
    rowText.includes("检测到主 CLI，但缺少 ACP 适配器。"),
    false,
    "statusMissingAdapter should omit trailing Chinese period to match sibling status badges",
  );

  // Visual QA P1 #2: missing_adapter uses primary emphasis; not_installed uses restrained secondary button
  const codexInstallBtn = view.getByTestId("acp-install-btn-codex_cli");
  const geminiInstallBtn = view.getByTestId("acp-install-btn-gemini_cli");
  assert.equal(codexInstallBtn.getAttribute("data-variant"), "primary");
  assert.ok(codexInstallBtn.className.includes("eo-settings-btn-primary"));
  assert.equal(geminiInstallBtn.getAttribute("data-variant"), "secondary");
  assert.ok(geminiInstallBtn.className.includes("eo-settings-btn-secondary"));

  // Full-width right-aligned install row layout
  const codexInstallRow = view.getByTestId("acp-install-row-codex_cli");
  assert.ok(codexInstallRow.className.includes("justify-between"));

  const probeBtn = view.getByTestId("acp-probe-btn-codex_cli") as HTMLButtonElement;
  assert.equal(probeBtn.disabled, true, "probe button must be disabled for missing_adapter without executable override");
  assert.ok(
    (probeBtn.getAttribute("title") ?? "").includes("检测到主 CLI，但缺少 ACP 适配器"),
    "disabled probe button should carry localized status tooltip",
  );
});

test("[Slice A4-B] LocalAcpAgentsSection 1-click install streams progress, handles failure+retry, and auto-rescans on success", async () => {
  let scans = 0;
  let installAttempts = 0;
  let emitProgress: ((ev: AcpInstallProgressEvent) => void) | null = null;
  let unsubscribed = false;

  const discoverFn = async (): Promise<AcpDiscoveredAdapter[]> => {
    scans += 1;
    return [
      {
        adapterId: "gemini_cli",
        displayName: "Gemini CLI",
        status: "not_installed",
        args: [],
        installable: true,
        npmPackage: "@google/gemini-cli",
      },
      {
        adapterId: "claude_code",
        displayName: "Claude Code",
        status: "not_installed",
        args: [],
        installable: true,
      },
      {
        adapterId: "codex_cli",
        displayName: "Codex CLI",
        status: installAttempts >= 2 ? "ready" : "missing_adapter",
        args: [],
        installable: true,
        npmPackage: "@agentclientprotocol/codex-acp",
      },
      {
        adapterId: "open_code",
        displayName: "OpenCode",
        status: "not_installed",
        args: [],
        installable: true,
      },
    ];
  };

  const installFn = async (
    req: AcpInstallAdapterRequest,
  ): Promise<AcpInstallAdapterResponse> => {
    installAttempts += 1;
    assert.equal(req.adapterId, "codex_cli");
    emitProgress?.({
      adapterId: "codex_cli",
      packageName: "@agentclientprotocol/codex-acp",
      stage: "installing",
      line: "added 42 packages",
      progressPct: 60,
    });
    if (installAttempts === 1) {
      throw {
        code: "ACP_INSTALL_FAILED",
        message: "install failed",
        context: JSON.stringify({ detail: "EACCES global prefix" }),
      };
    }
    return {
      adapterId: "codex_cli",
      packageName: "@agentclientprotocol/codex-acp",
      usedUserPrefix: true,
      exitCode: 0,
      elapsedMs: 900,
      stdoutTail: "ok",
      stderrTail: "",
      adapters: [
        {
          adapterId: "codex_cli",
          displayName: "Codex CLI",
          status: "ready",
          executable: "/opt/homebrew/bin/codex-acp",
          args: [],
          installable: true,
        },
      ],
    };
  };

  const view = render(
    <LocalAcpAgentsSection
      forceDesktop
      discoverFn={discoverFn}
      installFn={installFn}
      subscribeInstallProgressFn={async (handler) => {
        emitProgress = handler;
        return () => {
          unsubscribed = true;
          emitProgress = null;
        };
      }}
    />,
  );

  await waitFor(() => {
    assert.equal(view.getByTestId("acp-status-dot-codex_cli").getAttribute("data-status"), "missing_adapter");
  });
  const scansBefore = scans;

  // First attempt fails honestly and exposes retry button + error message
  fireEvent.click(view.getByTestId("acp-install-btn-codex_cli"));
  await waitFor(() => {
    assert.ok(
      view.getByTestId("acp-install-error-codex_cli").textContent?.includes("EACCES global prefix"),
    );
  });
  assert.ok(view.getByTestId("acp-install-progress-codex_cli").textContent?.includes("added 42 packages"));
  assert.equal(unsubscribed, true);

  // Retry succeeds, updates status to ready, and triggers auto-rescan
  unsubscribed = false;
  fireEvent.click(view.getByTestId("acp-install-btn-codex_cli"));
  await waitFor(() => {
    assert.equal(view.getByTestId("acp-status-dot-codex_cli").getAttribute("data-status"), "ready");
  });
  await waitFor(() => assert.ok(scans > scansBefore));
  assert.equal(installAttempts, 2);
});

test("[Slice A4-B] External MCP Clients card collapses by default, switches all 5 tabs, and shows zero-config live host bridge status", async () => {
  let configCalls = 0;
  const mockConfig: AcpExternalMcpConfigResponse = {
    serverName: "eostage-rs",
    cliPath: "/Applications/EOStage.app/Contents/MacOS/EOStage",
    cliFound: true,
    cliSource: "bundled_current_exe",
    port: 54321,
    usesPlaceholderPort: false,
    hostBridgeRunning: true,
    tokenEnvName: "EOSTAGE_MCP_TOKEN",
    claudeDesktopJson: '{"mcpServers":{"eostage-rs":{"command":"/Applications/EOStage.app/Contents/MacOS/EOStage","args":["mcp-bridge"]}}}',
    cursorJson: '{"mcpServers":{"cursor":true}}',
    codexCliToml: '[mcp_servers.eostage-rs]\ncommand = "/Applications/EOStage.app/Contents/MacOS/EOStage"\nargs = ["mcp-bridge"]',
    codexCliCommand: "codex mcp add eostage-rs -- /Applications/EOStage.app/Contents/MacOS/EOStage mcp-bridge",
    claudeCodeCommand: "claude mcp add eostage-rs -- /Applications/EOStage.app/Contents/MacOS/EOStage mcp-bridge",
    geminiCliJson: '{"mcpServers":{"gemini":true}}',
    notes: [],
  };

  const view = render(
    <LocalAcpAgentsSection
      forceDesktop
      discoverFn={async () => []}
      externalMcpConfigFn={async () => {
        configCalls += 1;
        return mockConfig;
      }}
    />,
  );

  // Collapsed by default
  assert.equal(view.queryByTestId("external-mcp-panel"), null);
  assert.equal(configCalls, 0);

  fireEvent.click(view.getByTestId("external-mcp-toggle-btn"));
  await waitFor(() => view.getByTestId("external-mcp-content-claude_desktop"));
  assert.equal(configCalls, 1);

  const statusBadge = view.getByTestId("external-mcp-status-badge");
  assert.equal(statusBadge.getAttribute("data-running"), "true");
  assert.ok(statusBadge.textContent?.includes("127.0.0.1:54321"));

  const reminderText = view.getByTestId("external-mcp-token-reminder").textContent ?? "";
  assert.ok(reminderText.includes("mcp-bridge"));
  assert.equal(reminderText.includes("<YOUR_EOSTAGE_MCP_TOKEN>"), false);
  assert.equal(reminderText.includes("41234"), false);
  assert.equal(reminderText.includes("未在可执行文件同级目录"), false);

  // Switch across all 5 client tabs
  fireEvent.click(view.getByTestId("external-mcp-tab-cursor"));
  assert.ok(view.getByTestId("external-mcp-content-cursor").textContent?.includes("cursor"));

  fireEvent.click(view.getByTestId("external-mcp-tab-gemini_cli"));
  assert.ok(view.getByTestId("external-mcp-content-gemini_cli").textContent?.includes("gemini"));

  fireEvent.click(view.getByTestId("external-mcp-tab-codex_cli"));
  const codexContent = view.getByTestId("external-mcp-content-codex_cli").textContent ?? "";
  assert.ok(codexContent.includes("[mcp_servers.eostage-rs]"));
  assert.ok(codexContent.includes("codex mcp add eostage-rs"));

  fireEvent.click(view.getByTestId("external-mcp-tab-claude_code"));
  assert.ok(
    view.getByTestId("external-mcp-content-claude_code").textContent?.includes("claude mcp add eostage-rs"),
  );
});

test("LocalAcpAgentsSection shows proactive Node.js/npm missing banner, disables 1-click install, and renders missing_adapter preinstall hint", async () => {
  let scanCount = 0;
  let npmAvailable = false;

  const view = render(
    <LocalAcpAgentsSection
      forceDesktop
      discoverFn={async () => {
        scanCount += 1;
        return {
          adapters: [
            {
              adapterId: "codex_cli",
              displayName: "Codex CLI",
              status: "missing_adapter",
              args: [],
              installable: true,
            },
            {
              adapterId: "gemini_cli",
              displayName: "Gemini CLI",
              status: "not_installed",
              args: [],
              installable: true,
            },
          ],
          npmAvailable,
          nodeAvailable: npmAvailable,
        };
      }}
    />,
  );

  await waitFor(() => view.getByTestId("acp-node-missing-banner"));
  const bannerText = view.getByTestId("acp-node-missing-banner").textContent ?? "";
  assert.ok(bannerText.includes("nodejs.org"));
  assert.ok(bannerText.includes("conda install -c conda-forge nodejs"));

  // 1-click install buttons disabled while npm is missing, with localized tooltip
  const codexInstallBtn = view.getByTestId("acp-install-btn-codex_cli") as HTMLButtonElement;
  assert.equal(codexInstallBtn.disabled, true);
  assert.ok((codexInstallBtn.getAttribute("title") ?? "").includes("Node.js"));

  // Pre-install managed adapter hint shown for missing_adapter
  assert.ok(view.getByTestId("acp-preinstall-hint-codex_cli").textContent?.includes("npx"));

  // Clicking Rescan inside the banner re-scans and clears the banner once npm is installed
  npmAvailable = true;
  fireEvent.click(view.getByTestId("acp-node-missing-rescan-btn"));
  await waitFor(() => {
    assert.ok(scanCount >= 2);
    assert.equal(view.queryByTestId("acp-node-missing-banner"), null);
  });
  assert.equal((view.getByTestId("acp-install-btn-codex_cli") as HTMLButtonElement).disabled, false);
});

test("[Carbon R1 P1-5] LocalAcpAgentsSection notifies workbench subscribers and clears stale cached probe results on install, rescan, and override save", async () => {
  let notifications = 0;
  const unsub = subscribeAcpConfigChanged(() => {
    notifications += 1;
  });

  // Seed a stale failed probe result for codex_cli
  recordAcpProbeResult("codex_cli", {
    adapterId: "codex_cli",
    status: "error",
    latencyMs: 5,
    detail: "stale failure",
    supportsHttpMcp: false,
    supportsSseMcp: false,
  });
  notifications = 0;

  let installed = false;
  const view = render(
    <LocalAcpAgentsSection
      forceDesktop
      discoverFn={async () => [
        {
          adapterId: "codex_cli",
          displayName: "Codex CLI",
          status: installed ? "ready" : "missing_adapter",
          args: [],
          installable: true,
        },
      ]}
      installFn={async () => {
        installed = true;
        return {
          adapterId: "codex_cli",
          packageName: "@agentclientprotocol/codex-acp",
          usedUserPrefix: true,
          exitCode: 0,
          elapsedMs: 100,
          stdoutTail: "ok",
          stderrTail: "",
          adapters: [
            {
              adapterId: "codex_cli",
              displayName: "Codex CLI",
              status: "ready",
              executable: "/opt/homebrew/bin/codex-acp",
              args: [],
              installable: true,
            },
          ],
        };
      }}
      subscribeInstallProgressFn={async () => () => {}}
    />,
  );

  try {
    await waitFor(() => view.getByTestId("acp-install-btn-codex_cli"));
    fireEvent.click(view.getByTestId("acp-install-btn-codex_cli"));
    await waitFor(() => {
      assert.equal(
        view.getByTestId("acp-status-dot-codex_cli").getAttribute("data-status"),
        "ready",
      );
    });
    assert.equal(getCachedAcpProbeResults().codex_cli, undefined);
    assert.ok(notifications >= 1, "install must notify workbench subscribers");

    // Manual rescan also notifies subscribers
    const beforeRescan = notifications;
    fireEvent.click(view.getByTestId("acp-rescan-btn"));
    await waitFor(() => assert.ok(notifications > beforeRescan));
  } finally {
    unsub();
  }
});
