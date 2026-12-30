import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  ACP_EVENT_MAP_LAYER_LOAD,
  EXTERNAL_MCP_HOST_SESSION_ID,
  formatAcpShellError,
  type AcpMapLayerLoadEvent,
} from "../../lib/acpClient.ts";
import {
  ACP_ADAPTER_PRESETS,
  acpAdapterKey,
  buildAcpChannelId,
  buildAcpPickerAdapters,
  buildAcpSessionStartLaunchOverrides,
  clearAcpReadOnlyNotice,
  clearAllAcpReadOnlyNotices,
  clearCachedAcpProbeResults,
  extractAcpHistoryIdFromReadOnlyUiId,
  getAcpReadOnlyNotice,
  isAcpAdapterReadyToSend,
  isAcpChannelId,
  isAcpPromptContinuationCurrent,
  isAcpReadOnlyUiSessionId,
  isSyntheticAcpUiSessionId,
  parseAcpChannelId,
  parseStaticArgsInput,
  recordAcpProbeResult,
  rememberAcpReadOnlyNotice,
  resolveAcpRewindPolicy,
  resolveNativeTargetSessionId,
  resolveTrackSwitchNotice,
  toAgentMapWorkspaceIdForSession,
  toBackendSessionIdForAcp,
  validateCustomAcpExecutable,
} from "../../lib/acpConfig.ts";
import {
  EOSTAGE_MCP_SERVER_NAME,
  buildAcpPermissionResolutionProgressEvent,
  describeAcpReadOnlyReasonKey,
  dispatchAcpAoiChanged,
  dispatchAcpMapLayerLoad,
  dispatchAcpSearchUpdated,
  finalizeAcpTurnEvents,
  hydrateAcpHistoryRecordToEvents,
  isAcpPermissionPlanId,
  mergeAcpStreamEvents,
  normalizeAcpPermissionRequestToConfirmCard,
  normalizeAcpSessionUpdate,
  parseAcpPermissionPlanId,
  resolveAcpPermissionOptionId,
  resolveAcpToolMeta,
  subscribeExternalMcpMapLayerLoad,
  validateAcpQuestionSubmission,
  type AcpStreamNormalizationState,
} from "./acpEventBridge.ts";
import { projectConfirmCard } from "./agentConversationLogic.ts";
import { classifyStreamEvents, type StreamConfirmCardItem, type StreamProgressCardItem } from "./agentStreamLogic.ts";
import { MESSAGES } from "../../i18n/locales.ts";
import {
  findControlFontViolations,
  findLineViolations,
} from "./w545SettingsTokens.test.ts";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const uiSrcDir = path.resolve(__dirname, "../..");

test("ACP preset registry contains all 4 required adapters", () => {
  assert.deepEqual(
    ACP_ADAPTER_PRESETS.map((p) => p.id),
    ["gemini_cli", "claude_code", "codex_cli", "open_code"],
  );
});

test("validateCustomAcpExecutable rejects relative paths and shell characters", () => {
  assert.deepEqual(validateCustomAcpExecutable(""), { ok: false, code: "empty" });
  assert.deepEqual(validateCustomAcpExecutable("./gemini"), { ok: false, code: "not_absolute" });
  assert.deepEqual(validateCustomAcpExecutable("gemini"), { ok: false, code: "not_absolute" });
  assert.deepEqual(validateCustomAcpExecutable("/usr/bin/gemini;rm -rf /"), { ok: false, code: "unsafe_chars" });
  assert.deepEqual(validateCustomAcpExecutable("/usr/bin/gemini$(id)"), { ok: false, code: "unsafe_chars" });
  assert.deepEqual(validateCustomAcpExecutable("/usr/bin/gemini\nfoo"), { ok: false, code: "unsafe_chars" });

  assert.deepEqual(validateCustomAcpExecutable("/opt/homebrew/bin/gemini"), {
    ok: true,
    normalized: "/opt/homebrew/bin/gemini",
  });
  assert.deepEqual(validateCustomAcpExecutable("C:\\Users\\demo\\gemini.exe"), {
    ok: true,
    normalized: "C:\\Users\\demo\\gemini.exe",
  });
});

test("parseStaticArgsInput handles quotes safely and rejects unclosed quotes", () => {
  assert.deepEqual(parseStaticArgsInput(""), { ok: true, args: [] });
  assert.deepEqual(parseStaticArgsInput("--acp --model 'gemini-2.5'"), {
    ok: true,
    args: ["--acp", "--model", "gemini-2.5"],
  });
  assert.deepEqual(parseStaticArgsInput("--config \"/path with space/a.json\""), {
    ok: true,
    args: ["--config", "/path with space/a.json"],
  });
  assert.deepEqual(
    parseStaticArgsInput("--config \"C:\\Users\\alice\\cfg.json\" --note \"say \\\"hi\\\" and \\\\\""),
    {
      ok: true,
      args: ["--config", "C:\\Users\\alice\\cfg.json", "--note", "say \"hi\" and \\"],
    },
  );
  assert.deepEqual(parseStaticArgsInput("--flag 'unterminated"), {
    ok: false,
    code: "unclosed_quote",
  });
  assert.deepEqual(parseStaticArgsInput("--flag\n--bad"), {
    ok: false,
    code: "control_char",
  });
});

test("channel id helpers round-trip builtin and custom ACP adapters", () => {
  const builtin = buildAcpChannelId("gemini_cli");
  assert.equal(isAcpChannelId(builtin), true);
  assert.deepEqual(parseAcpChannelId(builtin), { adapterId: "gemini_cli" });

  const custom = buildAcpChannelId("custom", "custom-abc");
  assert.equal(isAcpChannelId(custom), true);
  assert.deepEqual(parseAcpChannelId(custom), { adapterId: "custom", customId: "custom-abc" });

  assert.equal(isAcpChannelId("eostage-official"), false);
  assert.equal(parseAcpChannelId("eostage-official"), null);
  assert.equal(acpAdapterKey("custom", "abc"), "custom:abc");
});

test("buildAcpPickerAdapters filters disabled and not_installed adapters", () => {
  const items = buildAcpPickerAdapters(
    [
      { adapterId: "gemini_cli", displayName: "Gemini CLI", status: "ready", executable: "/opt/homebrew/bin/gemini", args: ["--acp"] },
      { adapterId: "claude_code", displayName: "Claude Code", status: "missing_adapter", args: [] },
      { adapterId: "codex_cli", displayName: "Codex CLI", status: "not_installed", args: [] },
      { adapterId: "open_code", displayName: "OpenCode", status: "ready", executable: "/usr/local/bin/opencode", args: ["acp"] },
    ],
    {
      adapters: { open_code: { enabled: false } },
      customAdapters: [
        { id: "c1", displayName: "My ACP", executable: "/usr/local/bin/my-acp", args: [], enabled: true },
        { id: "c2", displayName: "Disabled ACP", executable: "/usr/local/bin/off-acp", args: [], enabled: false },
      ],
    },
  );
  assert.deepEqual(
    items.map((i) => i.channelId),
    ["acp:gemini_cli", "acp:claude_code", "acp:custom:c1"],
  );
});

test("resolveTrackSwitchNotice enforces honest session isolation only when messages exist", () => {
  assert.deepEqual(
    resolveTrackSwitchNotice({
      activeTrack: "native_harness",
      targetTrack: "acp_local",
      targetAdapterKey: "gemini_cli",
      targetDisplayName: "Gemini CLI",
      hasExistingMessages: false,
    }),
    { shouldShowNotice: false, requiresNewSession: false, direction: null, targetName: "Gemini CLI" },
  );

  assert.deepEqual(
    resolveTrackSwitchNotice({
      activeTrack: "native_harness",
      targetTrack: "acp_local",
      targetAdapterKey: "gemini_cli",
      targetDisplayName: "Gemini CLI",
      hasExistingMessages: true,
    }),
    { shouldShowNotice: true, requiresNewSession: true, direction: "to_acp", targetName: "Gemini CLI" },
  );

  assert.deepEqual(
    resolveTrackSwitchNotice({
      activeTrack: "acp_local",
      activeAdapterKey: "gemini_cli",
      targetTrack: "native_harness",
      targetDisplayName: "EOStage",
      hasExistingMessages: true,
    }),
    { shouldShowNotice: true, requiresNewSession: true, direction: "to_native", targetName: "EOStage" },
  );

  assert.deepEqual(
    resolveTrackSwitchNotice({
      activeTrack: "acp_local",
      activeAdapterKey: "gemini_cli",
      targetTrack: "acp_local",
      targetAdapterKey: "claude_code",
      targetDisplayName: "Claude Code",
      hasExistingMessages: true,
    }),
    { shouldShowNotice: true, requiresNewSession: true, direction: "switch_acp", targetName: "Claude Code" },
  );

  assert.deepEqual(
    resolveTrackSwitchNotice({
      activeTrack: "acp_local",
      activeAdapterKey: "gemini_cli",
      targetTrack: "acp_local",
      targetAdapterKey: "gemini_cli",
      targetDisplayName: "Gemini CLI",
      hasExistingMessages: true,
    }),
    { shouldShowNotice: false, requiresNewSession: false, direction: null, targetName: "Gemini CLI" },
  );
});

test("acpEventBridge normalizes session updates, MCP tags, and permission confirm cards", () => {
  let seq = 1;
  const state: AcpStreamNormalizationState = {
    runId: "acp-run-1",
    nextSeq: () => seq++,
    thoughtText: "",
    messageText: "",
    thoughtStepIndex: 0,
    startedAtMs: 1000,
  };

  const thoughtEvents = normalizeAcpSessionUpdate(
    {
      sessionId: "acp-sess-1",
      agentSessionId: "agent-1",
      update: { sessionUpdate: "agent_thought_chunk", content: { type: "text", text: "Checking AOI" } },
    },
    state,
  );
  assert.equal(thoughtEvents.length, 1);
  assert.equal(thoughtEvents[0].kind, "thinking");

  const msgEvents = normalizeAcpSessionUpdate(
    {
      sessionId: "acp-sess-1",
      agentSessionId: "agent-1",
      update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Done." } },
    },
    state,
  );
  assert.equal(msgEvents.length, 1);
  assert.equal(msgEvents[0].kind, "message");
  assert.equal((msgEvents[0].payload as Record<string, unknown>).text, "Done.");

  const toolMeta = resolveAcpToolMeta({
    sessionUpdate: "tool_call",
    title: "search_scenes",
    _meta: { "gemini-cli": { mcp: { server_name: "eostage-rs-mcp", tool_name: "eostage_search_satellite_scenes" } } },
  });
  assert.equal(toolMeta.isEostageMcp, true);
  assert.equal(toolMeta.displayToolId, "eostage_search_satellite_scenes");

  const toolEvents = normalizeAcpSessionUpdate(
    {
      sessionId: "acp-sess-1",
      agentSessionId: "agent-1",
      update: {
        sessionUpdate: "tool_call_update",
        toolCallId: "tc-1",
        title: "eostage_get_workspace_state",
        status: "completed",
        content: [{ type: "content", content: { type: "text", text: "OK" } }],
      },
    },
    state,
  );
  assert.equal(toolEvents.length, 1);
  assert.equal(toolEvents[0].kind, "tool_round");
  assert.equal((toolEvents[0].payload as Record<string, unknown>).status, "done");
  assert.equal((toolEvents[0].payload as Record<string, unknown>).target_label, "EOStage");

  const confirmEv = normalizeAcpPermissionRequestToConfirmCard(
    {
      sessionId: "acp-sess-1",
      requestId: "req-42",
      source: "mcp",
      title: "Run Script",
      riskLevel: "high",
      summary: "Execute Python script",
      toolName: "eostage_code_runner_run",
      options: [
        { optionId: "allow-1", name: "Allow once", kind: "allow_once" },
        { optionId: "reject-1", name: "Reject", kind: "reject_once" },
      ],
      estimatedBytes: 1024,
    },
    "acp-run-1",
    seq++,
  );
  assert.equal(confirmEv.kind, "confirm_card");
  const planId = String((confirmEv.payload as Record<string, unknown>).plan_id);
  assert.equal(isAcpPermissionPlanId(planId), true);
  assert.deepEqual(parseAcpPermissionPlanId(planId), {
    sessionId: "acp-sess-1",
    requestId: "req-42",
  });
  assert.equal(
    resolveAcpPermissionOptionId(
      [
        { optionId: "allow-1", name: "Allow once", kind: "allow_once" },
        { optionId: "reject-1", name: "Reject", kind: "reject_once" },
      ],
      "allow",
    ),
    "allow-1",
  );
  assert.equal(
    resolveAcpPermissionOptionId(
      [
        { optionId: "allow-1", name: "Allow once", kind: "allow_once" },
        { optionId: "reject-1", name: "Reject", kind: "reject_once" },
      ],
      "reject",
    ),
    "reject-1",
  );
});

test("acpEventBridge dispatches AOI, search, and map layer events", () => {
  const calls: string[] = [];
  let capturedBbox: number[] | null = null;
  dispatchAcpAoiChanged(
    {
      source: "acp_mcp_bridge",
      session_id: "acp-sess-1",
      map_scope: "agent:acp-sess-1",
      working_aoi: {
        state: "Working",
        source_kind: "agent_mcp",
        geometry: { type: "Polygon", coordinates: [] },
        bbox: [100, 30, 101, 31],
        crs: "EPSG:4326",
        display_name: "Test AOI",
      },
    },
    {
      onOpenMap: () => calls.push("open"),
      onSyncWorkingAoi: () => calls.push("sync"),
      onFocusBounds: (b) => {
        calls.push("focus");
        capturedBbox = [b.west, b.south, b.east, b.north];
      },
    },
  );
  dispatchAcpSearchUpdated(
    {
      source: "acp_mcp_bridge",
      session_id: "acp-sess-1",
      map_scope: "agent:acp-sess-1",
      batch_id: "b-1",
      aoi_name: "Test AOI",
      total_items: 5,
    },
    { onOpenMap: () => calls.push("open-search"), onSearchUpdated: () => calls.push("search") },
  );
  dispatchAcpMapLayerLoad(
    {
      source: "acp_mcp_bridge",
      sessionId: "acp-sess-1",
      mapScope: "agent:acp-sess-1",
      layer: {
        layerId: "l-1",
        title: "Vel",
        sourcePath: "/ws/vel.tif",
        layerKind: "raster",
        opacity: 0.9,
        flyTo: true,
      },
    },
    { onOpenMap: () => calls.push("open-layer"), onMapLayerLoad: () => calls.push("layer") },
  );
  assert.deepEqual(calls, ["open", "sync", "focus", "open-search", "search", "open-layer", "layer"]);
  assert.deepEqual(capturedBbox, [100, 30, 101, 31]);
});

test("LocalAcpAgentsSection obeys W5-4/W5-5 token guards, zero hand-drawn SVG, and copy hygiene", () => {
  const filePath = path.resolve(uiSrcDir, "shell/components/settings/LocalAcpAgentsSection.tsx");
  const content = fs.readFileSync(filePath, "utf8");

  const lines = content.split(/\r?\n/);
  const lineViolations = lines.flatMap((line, idx) =>
    findLineViolations(line).map((v) => `L${idx + 1}: [${v.rule}] ${v.snippet}`),
  );
  assert.deepEqual(lineViolations, [], `Line token violations:\n${lineViolations.join("\n")}`);

  const controlViolations = findControlFontViolations(content);
  assert.deepEqual(
    controlViolations,
    [],
    `Control font violations: ${JSON.stringify(controlViolations)}`,
  );

  const codeWithoutComments = content
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/^\s*\/\/.*$/gm, "");
  assert.equal(/<svg\b/i.test(codeWithoutComments), false, "LocalAcpAgentsSection must not contain hand-drawn <svg>");
  assert.ok(content.includes("eo-settings-section"));
  assert.ok(content.includes("eo-settings-card"));
  assert.ok(content.includes("eo-settings-card-row"));
  assert.ok(content.includes("eo-settings-btn-primary"));

  // Verify zh-CN ACP strings never use forbidden terms
  for (const rel of ["i18n/locales/zh-CN/settings.ts", "i18n/locales/zh-CN/agent.ts"]) {
    const localeContent = fs.readFileSync(path.resolve(uiSrcDir, rel), "utf8");
    const acpIdx = localeContent.indexOf("acp: {");
    assert.ok(acpIdx >= 0, `acp block missing in ${rel}`);
    const acpSlice = localeContent.slice(acpIdx);
    assert.equal(/脚印|足迹/.test(acpSlice), false, `Forbidden term found in ${rel} acp block`);
  }
});

test("[P0-1] isSyntheticAcpUiSessionId identifies acp-ui-* synthetic sessions cleanly", () => {
  assert.equal(isSyntheticAcpUiSessionId("acp-ui-sess-1"), true);
  assert.equal(isSyntheticAcpUiSessionId("acp-ui-"), true);
  assert.equal(isSyntheticAcpUiSessionId("native-sess-1"), false);
  assert.equal(isSyntheticAcpUiSessionId(""), false);
  assert.equal(isSyntheticAcpUiSessionId(null), false);
  assert.equal(isSyntheticAcpUiSessionId(undefined), false);
});

test("[P0-2] resolveAcpPermissionOptionId never falls back across allow/reject kinds and progress_card closes state machine", () => {
  const allowOnly = [{ optionId: "allow-1", name: "Allow once", kind: "allow_once" as const }];
  assert.equal(resolveAcpPermissionOptionId(allowOnly, "allow"), "allow-1");
  assert.equal(resolveAcpPermissionOptionId(allowOnly, "reject"), undefined);

  const rejectOnly = [{ optionId: "reject-1", name: "Reject once", kind: "reject_once" as const }];
  assert.equal(resolveAcpPermissionOptionId(rejectOnly, "reject"), "reject-1");
  assert.equal(resolveAcpPermissionOptionId(rejectOnly, "allow"), undefined);

  const confirmEv = normalizeAcpPermissionRequestToConfirmCard(
    {
      sessionId: "acp-sess-2",
      requestId: "req-9",
      source: "mcp",
      title: "Run tool",
      riskLevel: "high",
      summary: "Run local script",
      toolName: "eostage_code_runner_run",
      options: allowOnly,
    },
    "acp-run-2",
    10,
  );
  const confirmItem = {
    seq: confirmEv.seq,
    ...(confirmEv.payload as Record<string, unknown>),
  } as unknown as StreamConfirmCardItem;
  assert.equal(projectConfirmCard(confirmItem, null).state, "pending");

  const approvedProgressEv = buildAcpPermissionResolutionProgressEvent(
    confirmItem.plan_id,
    "acp-run-2",
    "approved",
    11,
  );
  const approvedProgress = {
    seq: approvedProgressEv.seq,
    ...(approvedProgressEv.payload as Record<string, unknown>),
  } as unknown as StreamProgressCardItem;
  assert.equal(projectConfirmCard(confirmItem, approvedProgress).state, "approved");

  const rejectedProgressEv = buildAcpPermissionResolutionProgressEvent(
    confirmItem.plan_id,
    "acp-run-2",
    "rejected",
    12,
  );
  const rejectedProgress = {
    seq: rejectedProgressEv.seq,
    ...(rejectedProgressEv.payload as Record<string, unknown>),
  } as unknown as StreamProgressCardItem;
  assert.equal(projectConfirmCard(confirmItem, rejectedProgress).state, "rejected");
});

test("[P0-3] DesktopAgentWorkbench closes ACP session on switch/new chat and fences all 5 onAcp* listeners", () => {
  const wbContent = fs.readFileSync(
    path.resolve(uiSrcDir, "components/desktop/DesktopAgentWorkbench.tsx"),
    "utf8",
  );
  const closeCalls = wbContent.match(/closeActiveAcpSessionRef\.current\(\)/g) ?? [];
  assert.ok(closeCalls.length >= 3, "Expected closeActiveAcpSessionRef.current() in onOpenSession, onNewChat, and Alt+Up/Down");
  const fenceCalls = wbContent.match(/if\s*\(!isBoundAcpSessionActive\(\)\)\s*return;/g) ?? [];
  assert.ok(fenceCalls.length >= 5, "Expected session fence in all 5 onAcp* listeners");
});

test("[P1-1] MCP server name aligns with eostage-rs (+ legacy alias), AOI updates workbench polygon, and map layer flyTo focuses bounds", () => {
  assert.equal(EOSTAGE_MCP_SERVER_NAME, "eostage-rs");
  const primaryMeta = resolveAcpToolMeta({
    sessionUpdate: "tool_call",
    title: "search",
    _meta: { "gemini-cli": { mcp: { server_name: "eostage-rs", tool_name: "search_scenes" } } },
  });
  assert.equal(primaryMeta.isEostageMcp, true);

  const legacyMeta = resolveAcpToolMeta({
    sessionUpdate: "tool_call",
    title: "search",
    _meta: { "gemini-cli": { mcp: { server_name: "eostage-rs-mcp", tool_name: "search_scenes" } } },
  });
  assert.equal(legacyMeta.isEostageMcp, true);

  let updatedAoi: { name?: string; hasGeom: boolean; west: number } | null = null;
  dispatchAcpAoiChanged(
    {
      source: "acp_mcp_bridge",
      session_id: "acp-sess-1",
      map_scope: "agent:acp-sess-1",
      working_aoi: {
        state: "Working",
        source_kind: "agent_mcp",
        geometry: { type: "Polygon", coordinates: [[[100, 30], [101, 30], [101, 31], [100, 31], [100, 30]]] },
        bbox: [100, 30, 101, 31],
        crs: "EPSG:4326",
        display_name: "Chengdu Basin",
      },
    },
    {
      onUpdateAoi: (bounds, displayName, geometry) => {
        updatedAoi = { name: displayName, hasGeom: Boolean(geometry), west: bounds.west };
      },
    },
  );
  assert.deepEqual(updatedAoi, { name: "Chengdu Basin", hasGeom: true, west: 100 });

  let focusedLayerBounds: number[] | null = null;
  dispatchAcpMapLayerLoad(
    {
      source: "acp_mcp_bridge",
      sessionId: "acp-sess-1",
      mapScope: "agent:acp-sess-1",
      layer: {
        layerId: "layer-1",
        title: "Velocity",
        sourcePath: "/ws/vel.tif",
        layerKind: "raster",
        bbox: [102, 29, 103, 30],
        flyTo: true,
      },
    },
    {
      onFocusBounds: (b) => {
        focusedLayerBounds = [b.west, b.south, b.east, b.north];
      },
    },
  );
  assert.deepEqual(focusedLayerBounds, [102, 29, 103, 30]);
});

test("[P1-2] formatAcpShellError parses Tauri ShellError objects and all 6 ACP_*_FAILED codes are trilingual symmetric", () => {
  const formatted = formatAcpShellError(
    {
      code: "ACP_SESSION_START_FAILED",
      message: "internal",
      context: JSON.stringify({ detail: "spawn ENOENT" }),
    },
    "fallback",
  );
  assert.ok(formatted.includes("spawn ENOENT"));
  assert.equal(formatted.includes("[object Object]"), false);

  const messageOnly = formatAcpShellError({ message: "plain shell msg" }, "fallback");
  assert.equal(messageOnly, "plain shell msg");

  const emptyObj = formatAcpShellError({}, "fallback text");
  assert.equal(emptyObj, "fallback text");

  const acpErrorCodes = [
    "ACP_PROBE_FAILED",
    "ACP_SESSION_START_FAILED",
    "ACP_SESSION_PROMPT_FAILED",
    "ACP_SESSION_CANCEL_FAILED",
    "ACP_PERMISSION_RESPOND_FAILED",
    "ACP_SESSION_CLOSE_FAILED",
    "ACP_INSTALL_FAILED",
    "ACP_NODE_RUNTIME_MISSING",
    "ACP_SESSION_SET_MODEL_FAILED",
    "ACP_QUESTION_RESPOND_FAILED",
    "ACP_HISTORY_FAILED",
    "ACP_SESSION_RESUME_FAILED",
  ] as const;
  for (const locale of ["zh-CN", "en", "ja"] as const) {
    const table = MESSAGES[locale].errors.explanations as Record<string, string>;
    for (const code of acpErrorCodes) {
      assert.ok(typeof table[code] === "string" && table[code].length > 0, `Missing ${code} in ${locale}`);
    }
    assert.ok(MESSAGES[locale].settings.acp.errorPathTraversal.length > 0);
    assert.ok(MESSAGES[locale].agent.confirm.acpTitle.length > 0);
    assert.ok(MESSAGES[locale].agent.confirm.acpApprove.length > 0);
  }
});

test("[P1-3] validateCustomAcpExecutable blocks .. traversal and builtin adapters omit customExecutable/customArgs unless overridden", () => {
  assert.deepEqual(validateCustomAcpExecutable("/usr/local/../bin/gemini"), {
    ok: false,
    code: "invalidTraversal",
  });
  assert.deepEqual(validateCustomAcpExecutable("/opt/homebrew/bin/.."), {
    ok: false,
    code: "invalidTraversal",
  });
  assert.deepEqual(validateCustomAcpExecutable("C:\\Program Files\\agent\\..\\gemini.exe"), {
    ok: false,
    code: "invalidTraversal",
  });

  const adapters = buildAcpPickerAdapters(
    [
      { adapterId: "gemini_cli", displayName: "Gemini CLI", status: "ready", executable: "/opt/homebrew/bin/gemini", args: ["--acp"] },
      { adapterId: "claude_code", displayName: "Claude Code", status: "ready", executable: "/opt/homebrew/bin/claude-agent-acp", args: [] },
    ],
    {
      adapters: {
        claude_code: { enabled: true, executableOverride: "/custom/bin/claude", argsOverride: ["--stdio"] },
      },
      customAdapters: [
        { id: "c1", displayName: "Lab ACP", executable: "/usr/local/bin/lab-acp", args: ["--acp"], enabled: true },
      ],
    },
  );

  const gemini = adapters.find((a) => a.adapterId === "gemini_cli")!;
  assert.equal(gemini.resolvedExecutable, "/opt/homebrew/bin/gemini");
  assert.equal(gemini.customExecutableOverride, undefined);
  assert.deepEqual(buildAcpSessionStartLaunchOverrides(gemini), {});

  const claude = adapters.find((a) => a.adapterId === "claude_code")!;
  assert.deepEqual(buildAcpSessionStartLaunchOverrides(claude), {
    customExecutable: "/custom/bin/claude",
    customArgs: ["--stdio"],
  });

  const custom = adapters.find((a) => a.adapterId === "custom")!;
  assert.deepEqual(buildAcpSessionStartLaunchOverrides(custom), {
    customExecutable: "/usr/local/bin/lab-acp",
    customArgs: ["--acp"],
  });
});

test("[P1-4] ACP stream segments stay sealed across tool calls and final turn upgrades trailing message to conclusion without duplication", () => {
  let seq = 1;
  const state: AcpStreamNormalizationState = {
    runId: "acp-run-seg",
    nextSeq: () => seq++,
    thoughtText: "",
    messageText: "",
    thoughtStepIndex: 0,
    startedAtMs: 1000,
    messageSegmentIndex: 0,
    activeMessageSegmentSeq: null,
    activeSegmentText: "",
    activeThoughtSeq: null,
  };

  let events = mergeAcpStreamEvents(
    [],
    normalizeAcpSessionUpdate(
      { sessionId: "s1", agentSessionId: "a1", update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Searching " } } },
      state,
    ),
    state,
  );
  events = mergeAcpStreamEvents(
    events,
    normalizeAcpSessionUpdate(
      { sessionId: "s1", agentSessionId: "a1", update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "now." } } },
      state,
    ),
    state,
  );
  assert.equal(events.length, 1);
  const seg0Seq = events[0].seq;
  assert.equal((events[0].payload as Record<string, unknown>).text, "Searching now.");

  events = mergeAcpStreamEvents(
    events,
    normalizeAcpSessionUpdate(
      { sessionId: "s1", agentSessionId: "a1", update: { sessionUpdate: "tool_call", toolCallId: "tc-1", title: "eostage_search", status: "in_progress" } },
      state,
    ),
    state,
  );
  events = mergeAcpStreamEvents(
    events,
    normalizeAcpSessionUpdate(
      { sessionId: "s1", agentSessionId: "a1", update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Found 3 scenes." } } },
      state,
    ),
    state,
  );
  assert.equal(events.length, 3);
  assert.equal(events[0].seq, seg0Seq);
  assert.equal((events[0].payload as Record<string, unknown>).text, "Searching now.");
  assert.equal(events[1].kind, "tool_round");
  assert.equal(events[2].kind, "message");
  assert.equal((events[2].payload as Record<string, unknown>).text, "Found 3 scenes.");

  const finalized = finalizeAcpTurnEvents(events, {
    runId: "acp-run-seg",
    stopReason: "end_turn",
    state,
    fallbackSeq: seq++,
  });
  assert.equal(finalized.length, 3);
  assert.equal(finalized[0].kind, "message");
  assert.equal((finalized[0].payload as Record<string, unknown>).text, "Searching now.");
  assert.equal(finalized[1].kind, "tool_round");
  assert.equal(finalized[2].kind, "conclusion");
  assert.equal((finalized[2].payload as Record<string, unknown>).text, "Found 3 scenes.");
});

test("[P1-R2-2] toBackendSessionIdForAcp and toAgentMapWorkspaceIdForSession align ACP session IDs and map scopes", () => {
  assert.equal(toBackendSessionIdForAcp("acp-ui-sess-42"), "sess-42");
  assert.equal(toBackendSessionIdForAcp("acp-ui-"), null);
  assert.equal(toBackendSessionIdForAcp("native-sess-9"), "native-sess-9");
  assert.equal(toBackendSessionIdForAcp(""), null);
  assert.equal(toBackendSessionIdForAcp(null), null);
  assert.equal(toBackendSessionIdForAcp(undefined), null);

  assert.equal(toAgentMapWorkspaceIdForSession("sess-42", "acp-ui-sess-42"), "agent:acp-ui-sess-42");
  assert.equal(toAgentMapWorkspaceIdForSession("acp-ui-sess-42", "acp-ui-sess-42"), "agent:acp-ui-sess-42");
  assert.equal(toAgentMapWorkspaceIdForSession("sess-42", "other-native"), "agent:sess-42");
  assert.equal(toAgentMapWorkspaceIdForSession(null, "acp-ui-sess-42"), "agent:acp-ui-sess-42");
  assert.equal(toAgentMapWorkspaceIdForSession(null, null), null);
});

test("[R2-Note] normalizeAcpPermissionRequestToConfirmCard sets approval.decision to manual for outer turn timer pause", () => {
  const confirmEv = normalizeAcpPermissionRequestToConfirmCard(
    {
      sessionId: "acp-sess-timer",
      requestId: "req-timer-1",
      source: "mcp",
      title: "Download scenes",
      riskLevel: "high",
      summary: "Download 2 granules",
      toolName: "eostage_download_scenes",
      options: [
        { optionId: "allow-1", name: "Allow once", kind: "allow_once" },
        { optionId: "reject-1", name: "Reject", kind: "reject_once" },
      ],
    },
    "acp-run-timer",
    5,
  );
  const approval = (confirmEv.payload as Record<string, unknown>).approval as Record<string, unknown>;
  assert.deepEqual(approval, { state: "pending", decision: "manual" });
});

test("[P1-R2-1/P1-R2-2] DesktopAgentWorkbench guards all synthetic acp-ui-* native IPCs and never registers empty imageUrl raster", () => {
  const wbContent = fs.readFileSync(
    path.resolve(uiSrcDir, "components/desktop/DesktopAgentWorkbench.tsx"),
    "utf8",
  );
  assert.ok(
    wbContent.includes("if (!activeSessionId || isSyntheticAcpUiSessionId(activeSessionId)) {"),
    "sessionWork and permission handlers must short-circuit synthetic acp-ui-* sessions",
  );
  assert.ok(
    wbContent.includes("if (!activeSessionId || !activeRunId || isSyntheticAcpUiSessionId(activeSessionId)) return;"),
    "agentRunSteerList effect must short-circuit synthetic acp-ui-* sessions",
  );
  assert.ok(
    wbContent.includes("codeRunnerListScripts(activeWorkspaceV2Id, toBackendSessionIdForAcp(activeSessionId))"),
    "codeRunnerListScripts must strip acp-ui- prefix via toBackendSessionIdForAcp",
  );
  assert.ok(
    wbContent.includes("toAgentMapWorkspaceIdForSession(artifact.session_id, activeSessionId)"),
    "handleCodeRunnerArtifactUpdated must align artifact map scope via toAgentMapWorkspaceIdForSession",
  );
  assert.ok(
    wbContent.includes("const targetWorkspace: MapWorkspaceId = `agent:${boundUiSessId}`;"),
    "onAcpMapLayerLoad must target agent:${boundUiSessId} instead of payload.mapScope",
  );
  assert.equal(
    wbContent.includes('imageUrl: ""'),
    false,
    "onAcpMapLayerLoad must never register an empty raster with imageUrl: ''",
  );
  const acpCancelCalls = wbContent.match(/acpSessionCancel\(\{\s*sessionId:\s*activeAcpSessionIdRef\.current\s*\}\)/g) ?? [];
  assert.ok(
    acpCancelCalls.length >= 5,
    `Expected >= 5 acpSessionCancel calls (cancel, steer, steerQueued, editResend, revertAndEdit), found ${acpCancelCalls.length}`,
  );
});

test("[Codex PR248 P1] resolveNativeTargetSessionId honors explicit null override and blocks synthetic acp-ui-* IDs", () => {
  assert.equal(resolveNativeTargetSessionId({ targetSessionOverride: null }, "native-1"), null);
  assert.equal(resolveNativeTargetSessionId({ targetSessionOverride: null }, "acp-ui-acp-sess-1"), null);
  assert.equal(resolveNativeTargetSessionId(undefined, "acp-ui-acp-sess-1"), null);
  assert.equal(
    resolveNativeTargetSessionId({ targetSessionOverride: "acp-ui-acp-sess-2" }, "native-1"),
    null,
  );
  assert.equal(resolveNativeTargetSessionId(undefined, "native-1"), "native-1");
  assert.equal(resolveNativeTargetSessionId({ targetSessionOverride: "native-2" }, "native-1"), "native-2");
});

test("[Codex PR248 P1] isAcpPromptContinuationCurrent fences stale session and run continuations", () => {
  const origin = {
    originAcpSessionId: "acp-sess-1",
    originUiSessionId: "acp-ui-acp-sess-1",
    originRunId: "acp-run-1",
  };
  assert.equal(
    isAcpPromptContinuationCurrent(
      origin,
      { activeAcpSessionId: "acp-sess-1", activeUiSessionId: "acp-ui-acp-sess-1", activeRunId: "acp-run-1" },
      { requireMatchingRunId: true },
    ),
    true,
  );
  assert.equal(
    isAcpPromptContinuationCurrent(
      origin,
      { activeAcpSessionId: "acp-sess-2", activeUiSessionId: "acp-ui-acp-sess-1", activeRunId: "acp-run-1" },
      { requireMatchingRunId: true },
    ),
    false,
  );
  assert.equal(
    isAcpPromptContinuationCurrent(
      origin,
      { activeAcpSessionId: "acp-sess-1", activeUiSessionId: "native-99", activeRunId: "acp-run-1" },
      { requireMatchingRunId: true },
    ),
    false,
  );
  assert.equal(
    isAcpPromptContinuationCurrent(
      origin,
      { activeAcpSessionId: "acp-sess-1", activeUiSessionId: "acp-ui-acp-sess-1", activeRunId: "acp-run-2" },
      { requireMatchingRunId: true },
    ),
    false,
  );
});

test("[Codex PR248 P2] custom ACP adapter readiness and shared probe cache unlock composer independently of native channels", () => {
  clearCachedAcpProbeResults();
  const [customAdapter] = buildAcpPickerAdapters(
    [],
    {
      adapters: {},
      customAdapters: [
        { id: "lab", displayName: "Lab ACP", executable: "/usr/local/bin/lab-acp", args: ["--acp"], enabled: true },
      ],
    },
  );
  assert.equal(customAdapter.status, "auth_required");
  assert.equal(isAcpAdapterReadyToSend(customAdapter), true);

  assert.equal(
    isAcpAdapterReadyToSend({
      ...customAdapter,
      executable: "./relative-unsafe",
      resolvedExecutable: "./relative-unsafe",
      customExecutableOverride: "./relative-unsafe",
    }),
    false,
  );

  // Built-in adapter unprobed in auth_required stays gated until probe broadcasts ready
  const [builtinUnprobed] = buildAcpPickerAdapters(
    [{ adapterId: "gemini_cli", displayName: "Gemini CLI", status: "auth_required", executable: "/opt/homebrew/bin/gemini", args: ["--acp"] }],
    { adapters: {}, customAdapters: [] },
  );
  assert.equal(isAcpAdapterReadyToSend(builtinUnprobed), false);

  recordAcpProbeResult("gemini_cli", {
    adapterId: "gemini_cli",
    status: "ready",
    latencyMs: 25,
    protocolVersion: 1,
    supportsHttpMcp: false,
    supportsSseMcp: false,
  });
  const [builtinProbed] = buildAcpPickerAdapters(
    [{ adapterId: "gemini_cli", displayName: "Gemini CLI", status: "auth_required", executable: "/opt/homebrew/bin/gemini", args: ["--acp"] }],
    { adapters: {}, customAdapters: [] },
  );
  assert.equal(builtinProbed.status, "ready");
  assert.equal(isAcpAdapterReadyToSend(builtinProbed), true);
  clearCachedAcpProbeResults();
});

test("[Codex PR248 P2] resolveAcpRewindPolicy forbids mid-thread UI-only divergence and restarts on turn 0", () => {
  assert.equal(resolveAcpRewindPolicy(0), "close_and_restart");
  assert.equal(resolveAcpRewindPolicy(1), "refuse_mid_thread");
  assert.equal(resolveAcpRewindPolicy(4), "refuse_mid_thread");

  const wbContent = fs.readFileSync(path.resolve(uiSrcDir, "components/desktop/DesktopAgentWorkbench.tsx"), "utf8");
  assert.ok(wbContent.includes("resolveNativeTargetSessionId(options, activeSessionId)"));
  assert.ok(wbContent.includes("isAcpPromptContinuationCurrent("));
  assert.ok(wbContent.includes("isAcpAdapterReadyToSend(selectedAcpAdapter)"));
  assert.ok(wbContent.includes('resolveAcpRewindPolicy(keptEvents.length) === "refuse_mid_thread"'));
  assert.ok(wbContent.includes("await closeActiveAcpSession();"));
});

test("[Slice A4-B] validateAcpQuestionSubmission mirrors backend validation rules", () => {
  const singleEvent = {
    sessionId: "s1",
    agentSessionId: "a1",
    requestId: "q1",
    source: "request",
    expectsResponse: true,
    prompt: "Pick one",
    multiSelect: false,
    allowFreeText: false,
    options: [
      { id: "a", label: "A" },
      { id: "b", label: "B" },
    ],
    questions: [],
  };

  assert.deepEqual(
    validateAcpQuestionSubmission(singleEvent, { single: { selectedOptionIds: [], freeText: "" } }),
    { ok: false, code: "empty_answer", questionId: undefined },
  );
  assert.deepEqual(
    validateAcpQuestionSubmission(singleEvent, { single: { selectedOptionIds: ["a", "b"], freeText: "" } }),
    { ok: false, code: "too_many_options", questionId: undefined },
  );
  assert.deepEqual(
    validateAcpQuestionSubmission(singleEvent, { single: { selectedOptionIds: [], freeText: "nope" } }),
    { ok: false, code: "free_text_disallowed", questionId: undefined },
  );
  assert.deepEqual(
    validateAcpQuestionSubmission(singleEvent, { single: { selectedOptionIds: ["bogus"], freeText: "" } }),
    { ok: false, code: "unknown_option", questionId: undefined },
  );
  assert.deepEqual(
    validateAcpQuestionSubmission(
      { ...singleEvent, allowFreeText: true },
      { single: { selectedOptionIds: [], freeText: "x".repeat(8 * 1024 + 1) } },
    ),
    { ok: false, code: "free_text_too_long", questionId: undefined },
  );
  assert.deepEqual(
    validateAcpQuestionSubmission(
      { ...singleEvent, multiSelect: true, allowFreeText: true },
      { single: { selectedOptionIds: ["a", "b"], freeText: "note" } },
    ),
    { ok: true, selectedOptionIds: ["a", "b"], freeText: "note", answers: [] },
  );
});

test("[Slice A4-B] hydrateAcpHistoryRecordToEvents upgrades trailing assistant turn and maps read-only reasons", () => {
  const { events, nextSeq } = hydrateAcpHistoryRecordToEvents({
    schemaVersion: 1,
    metadata: {
      id: "acph-demo",
      adapterId: "gemini_cli",
      adapterLabel: "Gemini CLI",
      modelId: "gemini-2.5-pro",
      title: "Demo",
      supportsLoadSession: true,
      createdAtMs: 1000,
      updatedAtMs: 2000,
      turnCount: 1,
    },
    events: [
      { seq: 1, timestampMs: 1001, kind: "user", text: "Search scenes" },
      { seq: 2, timestampMs: 1002, kind: "thought", text: "Planning query" },
      { seq: 3, timestampMs: 1003, kind: "tool", text: "eostage_search", metadata: { toolCallId: "tc-9", status: "completed" } },
      { seq: 4, timestampMs: 1004, kind: "assistant", text: "Found 5 scenes." },
      { seq: 5, timestampMs: 1005, kind: "conclusion", text: "end_turn" },
    ],
  });

  assert.equal(events.length, 4);
  assert.equal(events[0].kind, "message");
  assert.equal(events[1].kind, "thinking");
  assert.equal(events[2].kind, "tool_round");
  assert.equal(events[3].kind, "conclusion");
  assert.equal((events[3].payload as Record<string, unknown>).text, "Found 5 scenes.");
  assert.ok(nextSeq >= 5);

  assert.equal(describeAcpReadOnlyReasonKey("adapter_no_load_session"), "agent.acp.readOnlyReasonNoLoad");
  assert.equal(describeAcpReadOnlyReasonKey("missing_remote_session_id"), "agent.acp.readOnlyReasonMissingSession");
  assert.equal(describeAcpReadOnlyReasonKey("workspace_unavailable: gone"), "agent.acp.readOnlyReasonWorkspaceMissing");
  assert.equal(describeAcpReadOnlyReasonKey("adapter_unavailable: missing"), "agent.acp.readOnlyReasonAdapterMissing");
  assert.equal(describeAcpReadOnlyReasonKey("something_else"), "agent.acp.readOnlyReasonGeneric");
});

test("[Slice A4-B] New ACP UI components use zero native radio inputs, zero hand-drawn SVGs, and symmetric trilingual i18n", () => {
  for (const rel of [
    "components/desktop/agent/AcpQuestionCard.tsx",
    "components/desktop/AcpSessionControlsBar.tsx",
    "shell/components/settings/LocalAcpAgentsSection.tsx",
  ]) {
    const content = fs.readFileSync(path.resolve(uiSrcDir, rel), "utf8");
    const codeOnly = content
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/^\s*\/\/.*$/gm, "");
    assert.equal(/type\s*=\s*["']radio["']/.test(codeOnly), false, `${rel} must not use native radio inputs`);
    assert.equal(/<svg\b/i.test(codeOnly), false, `${rel} must not contain hand-drawn SVGs`);
  }

  // Symmetric trilingual keys in settings.acp and agent.acp
  const zhSettingsKeys = Object.keys(MESSAGES["zh-CN"].settings.acp).sort();
  const zhAgentKeys = Object.keys(MESSAGES["zh-CN"].agent.acp).sort();
  for (const locale of ["en", "ja"] as const) {
    assert.deepEqual(
      Object.keys(MESSAGES[locale].settings.acp).sort(),
      zhSettingsKeys,
      `settings.acp key mismatch in ${locale}`,
    );
    assert.deepEqual(
      Object.keys(MESSAGES[locale].agent.acp).sort(),
      zhAgentKeys,
      `agent.acp key mismatch in ${locale}`,
    );
  }
});

test("[Carbon R1] Regression guards for P1-1..P1-4 wiring invariants in DesktopAgentWorkbench and AgentComposer", () => {
  const wbContent = fs.readFileSync(
    path.resolve(uiSrcDir, "components/desktop/DesktopAgentWorkbench.tsx"),
    "utf8",
  );
  // P1-1: epoch fence & global resume lock
  assert.ok(wbContent.includes("const acpLifecycleEpochRef = useRef<number>(0);"));
  assert.ok(wbContent.includes("acpLifecycleEpochRef.current += 1;"));
  assert.ok(wbContent.includes("if (acpResumingRef.current) return;"));
  assert.ok(wbContent.includes("if (acpLifecycleEpochRef.current !== epoch)"));

  // P1-2: resume forwards customExecutable/customArgs and matches custom adapters by displayName
  assert.ok(wbContent.includes("const launchOverrides = preMatchedAdapter"));
  assert.ok(wbContent.includes("...launchOverrides,"));
  assert.ok(wbContent.includes('a.adapterId === "custom" && a.displayName === meta.adapterLabel'));
  assert.ok(wbContent.includes("...(matchedAdapter?.customId ? { acp_custom_id: matchedAdapter.customId } : {}),"));

  // P1-3: pending AcpQuestionCard cleanup, settled clearing, and activeRunParked timer pause
  const cancelQuestionCalls = wbContent.match(/cancelPendingAcpQuestions\(\);/g) ?? [];
  assert.ok(cancelQuestionCalls.length >= 4, `Expected >= 4 cancelPendingAcpQuestions() calls, found ${cancelQuestionCalls.length}`);
  assert.ok(wbContent.includes("activeRunParkedForAcpQuestion"));
  assert.ok(wbContent.includes('setAcpQuestions((prev) => prev.filter((q) => q.status === "pending"))'));

  // P1-4: read_only_transcript blocks edit-resend/revert and uses readOnlyBlockedReason instead of faking channelReadiness
  const roGuards = wbContent.match(/if \(acpReadOnlyNotice !== null\)/g) ?? [];
  assert.ok(roGuards.length >= 2, `Expected >= 2 read-only mutation guards, found ${roGuards.length}`);
  assert.ok(wbContent.includes("readOnlyBlockedReason={activeReadOnlyBlockedReason}"));

  const composerContent = fs.readFileSync(
    path.resolve(uiSrcDir, "components/desktop/AgentComposer.tsx"),
    "utf8",
  );
  assert.ok(composerContent.includes("readOnlyBlockedReason?: string | null;"));
  assert.ok(composerContent.includes('data-testid="composer-readonly-blocked-hint"'));
  assert.ok(composerContent.includes("!readOnlyBlockedReason && !channelReadiness.ready"));
});

test("[E2E P1] Read-only ACP transcript cache, classifyStreamEvents rendering with empty runs, and remount rehydration guards", () => {
  clearAllAcpReadOnlyNotices();
  assert.equal(isAcpReadOnlyUiSessionId("acp-ui-ro-hist_nyingchi_sbas_01"), true);
  assert.equal(isAcpReadOnlyUiSessionId("acp-ui-ro-"), false);
  assert.equal(isAcpReadOnlyUiSessionId("acp-ui-sess-1"), false);
  assert.equal(
    extractAcpHistoryIdFromReadOnlyUiId("acp-ui-ro-hist_nyingchi_sbas_01"),
    "hist_nyingchi_sbas_01",
  );
  assert.equal(extractAcpHistoryIdFromReadOnlyUiId("acp-ui-sess-1"), null);

  rememberAcpReadOnlyNotice("acp-ui-ro-hist_nyingchi_sbas_01", {
    reason: "adapter_no_load_session",
    adapterId: "gemini_cli",
    adapterLabel: "Gemini CLI",
  });
  assert.deepEqual(getAcpReadOnlyNotice("acp-ui-ro-hist_nyingchi_sbas_01"), {
    reason: "adapter_no_load_session",
    adapterId: "gemini_cli",
    adapterLabel: "Gemini CLI",
  });
  clearAcpReadOnlyNotice("acp-ui-ro-hist_nyingchi_sbas_01");
  assert.equal(getAcpReadOnlyNotice("acp-ui-ro-hist_nyingchi_sbas_01"), null);

  // Verify hydrated user + assistant + conclusion turns classify as visible stream items even when runs = []
  const { events } = hydrateAcpHistoryRecordToEvents({
    schemaVersion: 1,
    metadata: {
      id: "hist_nyingchi_sbas_01",
      adapterId: "gemini_cli",
      adapterLabel: "Gemini CLI",
      title: "林芝巴宜区 SBAS 检索",
      supportsLoadSession: false,
      createdAtMs: 1000,
      updatedAtMs: 2000,
      turnCount: 1,
    },
    events: [
      { seq: 1, timestampMs: 1001, kind: "user", text: "林芝巴宜区 Sentinel-1 SBAS 检索" },
      { seq: 2, timestampMs: 1002, kind: "assistant", text: "已命中 Track 70 升轨数据。" },
      { seq: 3, timestampMs: 1003, kind: "conclusion", text: "end_turn" },
    ],
  });
  const classified = classifyStreamEvents(events, { settledRunIds: new Set() });
  assert.equal(classified.length, 2);
  assert.equal(classified[0].kind, "message");
  assert.equal(classified[0].role, "user");
  assert.ok(classified[0].text.includes("林芝"));
  assert.equal(classified[1].kind, "conclusion");
  assert.ok(classified[1].text.includes("Track 70"));

  // Source guards for DesktopAgentWorkbench remount & echo-wipe fix
  const wbContent = fs.readFileSync(
    path.resolve(uiSrcDir, "components/desktop/DesktopAgentWorkbench.tsx"),
    "utf8",
  );
  assert.ok(
    wbContent.includes("openSessionId === activeSessionIdRef.current &&"),
    "onOpenSession must skip wiping already-active synthetic ACP session echoed by parent",
  );
  assert.ok(
    wbContent.includes("const record = await acpHistoryLoad(readonlyHistoryId);"),
    "loadSessionHistory must rehydrate acp-ui-ro-* sessions via acpHistoryLoad",
  );
  assert.ok(
    wbContent.includes("rememberAcpReadOnlyNotice(readonlyUiId, notice);"),
    "handleAcpResumeHistory must cache read-only notice across remounts",
  );
  assert.ok(
    wbContent.includes("saveSessionExecutionTrack(readonlyUiId,"),
    "handleAcpResumeHistory must persist execution track for read-only ACP session so adapter does not reset",
  );
});

test("[Codex PR255 P2] closeActiveAcpSession and handleAcpResumeHistory clear stale active ACP run state", () => {
  const wbContent = fs.readFileSync(
    path.resolve(uiSrcDir, "components/desktop/DesktopAgentWorkbench.tsx"),
    "utf8",
  );

  const closeStart = wbContent.indexOf("const closeActiveAcpSession = useCallback");
  const closeEnd = wbContent.indexOf("closeActiveAcpSessionRef.current = closeActiveAcpSession;", closeStart);
  assert.ok(closeStart > 0 && closeEnd > closeStart);
  const closeBody = wbContent.slice(closeStart, closeEnd);
  assert.ok(closeBody.includes('activeRunIdRef.current?.startsWith("acp-run-")'));
  assert.ok(closeBody.includes("activeRunIdRef.current = null;"));
  assert.ok(closeBody.includes("setActiveRunId(null);"));
  assert.ok(closeBody.includes("liveDeltaStore.setImmediate(null);"));

  const resumeStart = wbContent.indexOf("const handleAcpResumeHistory = useCallback");
  const resumeEnd = wbContent.indexOf("const handleAcpDeleteHistory = useCallback", resumeStart);
  assert.ok(resumeStart > 0 && resumeEnd > resumeStart);
  const resumeBody = wbContent.slice(resumeStart, resumeEnd);
  const clearRefMatches = resumeBody.match(/activeRunIdRef\.current = null;/g) ?? [];
  const clearStateMatches = resumeBody.match(/setActiveRunId\(null\);/g) ?? [];
  const clearDeltaMatches = resumeBody.match(/liveDeltaStore\.setImmediate\(null\);/g) ?? [];
  assert.ok(clearRefMatches.length >= 2, "handleAcpResumeHistory must clear activeRunIdRef on close and hydrate");
  assert.ok(clearStateMatches.length >= 2, "handleAcpResumeHistory must clear activeRunId on close and hydrate");
  assert.ok(clearDeltaMatches.length >= 2, "handleAcpResumeHistory must clear liveDeltaStore on close and hydrate");
  assert.ok(resumeBody.includes("setRuns([]);"));
});

test("[Codex PR268 P2] subscribeExternalMcpMapLayerLoad dispatches external MCP layer loads into manual workspace without active ACP session and isolates other sessions", async () => {
  const listeners: Array<(ev: { payload: unknown }) => void> = [];
  let unlistenCalled = 0;
  const fakeListen = async <T>(
    event: string,
    handler: (ev: { payload: T }) => void,
  ) => {
    assert.equal(event, ACP_EVENT_MAP_LAYER_LOAD);
    const wrapped = handler as (ev: { payload: unknown }) => void;
    listeners.push(wrapped);
    return () => {
      unlistenCalled += 1;
      const idx = listeners.indexOf(wrapped);
      if (idx >= 0) listeners.splice(idx, 1);
    };
  };

  const opened: number[] = [];
  const inspectedPaths: string[] = [];
  const pushedWorkspaces: string[] = [];
  const patchedLayers: Array<{ id: string; patch: { title?: string; opacity?: number }; workspace: string }> = [];
  const focusedBounds: Array<{ west: number; south: number; east: number; north: number; crs: string }> = [];
  const fallbackVectors: Array<{ workspace: string; id: string; title: string }> = [];
  const errors: string[] = [];

  const unlisten = await subscribeExternalMcpMapLayerLoad(
    {
      targetWorkspace: "manual",
      hasInspectBridge: () => true,
      inspectLocalGisFile: async (filePath) => {
        inspectedPaths.push(filePath);
        if (filePath.includes("fail-vector")) {
          throw new Error("vector inspect error");
        }
        if (filePath.includes("fail-raster")) {
          return { kind: "raster", fail: true };
        }
        return { filePath };
      },
      pushLocalGisResultToMapLayer: (inspected, workspace) => {
        const rec = inspected as { filePath?: string; fail?: boolean };
        if (rec.fail) {
          return { ok: false, error: "raster preview unavailable" };
        }
        pushedWorkspaces.push(workspace);
        return {
          ok: true,
          layer: {
            id: "manual-layer-1",
            title: "Auto Title",
            bbox: [103.1, 30.1, 103.9, 30.9],
          },
        };
      },
      updateMapLayer: (layerId, patch, workspace) => {
        patchedLayers.push({ id: layerId, patch, workspace });
      },
      registerVectorFallbackLayer: (workspace, layer) => {
        fallbackVectors.push({ workspace, id: layer.id, title: layer.title });
      },
      onOpenMap: () => opened.push(1),
      onFocusBounds: (bounds) => focusedBounds.push(bounds),
      onError: (msg) => errors.push(msg),
    },
    { listener: fakeListen },
  );

  const emit = (payload: AcpMapLayerLoadEvent) => {
    for (const fn of [...listeners]) {
      fn({ payload });
    }
  };

  // 1. Non-matching ACP session ID must be ignored by the persistent external-MCP consumer.
  emit({
    source: "acp_mcp_bridge",
    sessionId: "acp-sess-isolated",
    mapScope: "agent:acp-sess-isolated",
    layer: {
      layerId: "ignored-layer",
      title: "Ignored",
      sourcePath: "/ws/ignored.tif",
      layerKind: "raster",
      opacity: 0.7,
      flyTo: true,
      bbox: [1, 2, 3, 4],
    },
  });
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(opened.length, 0);
  assert.equal(inspectedPaths.length, 0);
  assert.equal(pushedWorkspaces.length, 0);

  // 2. External MCP host event reaches subscriber with no active ACP session, pushes to "manual", patches title/opacity, and focuses bounds.
  emit({
    source: "acp_mcp_bridge",
    sessionId: EXTERNAL_MCP_HOST_SESSION_ID,
    mapScope: `agent:${EXTERNAL_MCP_HOST_SESSION_ID}`,
    layer: {
      layerId: "ext-vel-1",
      title: "External InSAR Velocity",
      sourcePath: "/ws/outputs/vel.tif",
      layerKind: "insar_velocity",
      opacity: 1.5,
      flyTo: true,
    },
  });
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(opened.length, 1);
  assert.deepEqual(inspectedPaths, ["/ws/outputs/vel.tif"]);
  assert.deepEqual(pushedWorkspaces, ["manual"]);
  assert.deepEqual(patchedLayers, [
    {
      id: "manual-layer-1",
      patch: { title: "External InSAR Velocity", opacity: 1 },
      workspace: "manual",
    },
  ]);
  assert.deepEqual(focusedBounds, [
    { west: 103.1, south: 30.1, east: 103.9, north: 30.9, crs: "EPSG:4326" },
  ]);

  // 3. Vector fallback registers into "manual" on inspect failure; raster failure reports error without registering empty raster.
  emit({
    source: "acp_mcp_bridge",
    sessionId: EXTERNAL_MCP_HOST_SESSION_ID,
    mapScope: `agent:${EXTERNAL_MCP_HOST_SESSION_ID}`,
    layer: {
      layerId: "ext-vec-1",
      title: "AOI Boundary",
      sourcePath: "/ws/fail-vector.geojson",
      layerKind: "vector",
      opacity: 0.8,
      flyTo: false,
    },
  });
  emit({
    source: "acp_mcp_bridge",
    sessionId: EXTERNAL_MCP_HOST_SESSION_ID,
    mapScope: `agent:${EXTERNAL_MCP_HOST_SESSION_ID}`,
    layer: {
      layerId: "ext-ras-fail",
      title: "Broken Raster",
      sourcePath: "/ws/fail-raster.tif",
      layerKind: "raster",
      opacity: 0.8,
      flyTo: false,
    },
  });
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(fallbackVectors, [
    { workspace: "manual", id: "ext-vec-1", title: "AOI Boundary" },
  ]);
  assert.deepEqual(errors, ["raster preview unavailable"]);

  unlisten();
  assert.equal(unlistenCalled, 1);

  // 4. Source parity guard: DesktopWorkbench mounts persistent consumer and Rust constant matches TS constant.
  const desktopWbContent = fs.readFileSync(
    path.resolve(uiSrcDir, "components/desktop/DesktopWorkbench.tsx"),
    "utf8",
  );
  assert.ok(
    desktopWbContent.includes("subscribeExternalMcpMapLayerLoad({"),
    "DesktopWorkbench must mount persistent external MCP map layer consumer",
  );
  assert.ok(
    desktopWbContent.includes('targetWorkspace: "manual"'),
    "DesktopWorkbench external MCP consumer must target manual workspace map",
  );
  const rustHostContent = fs.readFileSync(
    path.resolve(uiSrcDir, "../../src-tauri/src/acp_host.rs"),
    "utf8",
  );
  assert.ok(
    rustHostContent.includes(`EXTERNAL_MCP_HOST_SESSION_ID: &str = "${EXTERNAL_MCP_HOST_SESSION_ID}";`),
    "TS EXTERNAL_MCP_HOST_SESSION_ID must match Rust acp_host.rs constant",
  );
});
