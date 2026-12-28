import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  ACP_ADAPTER_PRESETS,
  acpAdapterKey,
  buildAcpChannelId,
  buildAcpPickerAdapters,
  isAcpChannelId,
  parseAcpChannelId,
  parseStaticArgsInput,
  resolveTrackSwitchNotice,
  validateCustomAcpExecutable,
} from "../../lib/acpConfig.ts";
import {
  dispatchAcpAoiChanged,
  dispatchAcpMapLayerLoad,
  dispatchAcpSearchUpdated,
  isAcpPermissionPlanId,
  normalizeAcpPermissionRequestToConfirmCard,
  normalizeAcpSessionUpdate,
  parseAcpPermissionPlanId,
  resolveAcpPermissionOptionId,
  resolveAcpToolMeta,
  type AcpStreamNormalizationState,
} from "./acpEventBridge.ts";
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
