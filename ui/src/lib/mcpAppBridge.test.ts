import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  MCP_APP_DEFAULT_HEIGHT_PX,
  MCP_APP_MAX_HEIGHT_PX,
  MCP_APP_MAX_SEND_MESSAGE_CHARS,
  MCP_APP_MIN_HEIGHT_PX,
  clampMcpAppHeight,
  createMcpAppHostMessageHandler,
  extractMcpUiCardsFromToolRounds,
  isValidMcpBridgeMessageEvent,
  isValidMcpUiUri,
} from "./mcpAppBridge.ts";

describe("mcpAppBridge", () => {
  it("clamps iframe heights strictly to 80..720px", () => {
    assert.equal(clampMcpAppHeight(0), MCP_APP_MIN_HEIGHT_PX);
    assert.equal(clampMcpAppHeight(-50), MCP_APP_MIN_HEIGHT_PX);
    assert.equal(clampMcpAppHeight(79.4), MCP_APP_MIN_HEIGHT_PX);
    assert.equal(clampMcpAppHeight(80), 80);
    assert.equal(clampMcpAppHeight(320.6), 321);
    assert.equal(clampMcpAppHeight(720), 720);
    assert.equal(clampMcpAppHeight(9999), MCP_APP_MAX_HEIGHT_PX);
    assert.equal(clampMcpAppHeight(Number.NaN), MCP_APP_DEFAULT_HEIGHT_PX);
    assert.equal(clampMcpAppHeight("300"), MCP_APP_DEFAULT_HEIGHT_PX);
  });

  it("validates ui:// URIs strictly and rejects other schemes", () => {
    assert.equal(isValidMcpUiUri("ui://eo/cards/scene-stats"), true);
    assert.equal(isValidMcpUiUri("http" + "://localhost/app.html"), false);
    assert.equal(isValidMcpUiUri("https" + "://localhost/app.html"), false);
    assert.equal(isValidMcpUiUri("javascript:alert(1)"), false);
    assert.equal(isValidMcpUiUri("data:text/html,<h1>x</h1>"), false);
    assert.equal(isValidMcpUiUri("ui://"), false);
    assert.equal(isValidMcpUiUri("ui://eo/../secret"), false);
    assert.equal(isValidMcpUiUri("ui://eo/has space"), false);
  });

  it("verifies event.source AND 128-bit nonce before dispatching any message", async () => {
    const fakeIframeWindow = { tag: "iframe" } as unknown as MessageEventSource;
    const otherWindow = { tag: "other" } as unknown as MessageEventSource;
    const validNonce = "0123456789abcdef0123456789abcdef";

    assert.equal(
      isValidMcpBridgeMessageEvent(
        {
          source: fakeIframeWindow,
          data: { jsonrpc: "2.0", method: "ui/initialize", nonce: validNonce },
        },
        fakeIframeWindow,
        validNonce,
      ),
      true,
    );

    // Wrong event.source must be rejected
    assert.equal(
      isValidMcpBridgeMessageEvent(
        {
          source: otherWindow,
          data: { jsonrpc: "2.0", method: "ui/initialize", nonce: validNonce },
        },
        fakeIframeWindow,
        validNonce,
      ),
      false,
    );

    // Wrong or missing nonce must be rejected
    assert.equal(
      isValidMcpBridgeMessageEvent(
        {
          source: fakeIframeWindow,
          data: {
            jsonrpc: "2.0",
            method: "ui/initialize",
            nonce: "ffffffffffffffffffffffffffffffff",
          },
        },
        fakeIframeWindow,
        validNonce,
      ),
      false,
    );
    assert.equal(
      isValidMcpBridgeMessageEvent(
        {
          source: fakeIframeWindow,
          data: { jsonrpc: "2.0", method: "ui/initialize" },
        },
        fakeIframeWindow,
        validNonce,
      ),
      false,
    );
  });

  it("handles ui/initialize, size-changed clamping, and same-connector ui/call-tool", async () => {
    const fakeIframeWindow = { tag: "iframe" } as unknown as MessageEventSource;
    const validNonce = "abcdef0123456789abcdef0123456789";
    const posted: unknown[] = [];
    const heights: number[] = [];
    const calledTools: Array<{ name: string; args: Record<string, unknown> }> = [];

    const handler = createMcpAppHostMessageHandler(() => fakeIframeWindow, {
      connectorId: "eo-analytics",
      resourceUri: "ui://eo-analytics/chart",
      nonce: validNonce,
      locale: "en",
      getThemeTokens: () => ({
        theme: "dark",
        colorScheme: "dark",
        variables: { "--sp-surface": "#111318" },
      }),
      postToIframe: (payload) => posted.push(payload),
      onResize: (h) => heights.push(h),
      onCallTool: async (name, args) => {
        calledTools.push({ name, args });
        return {
          status: "executed",
          connector_id: "eo-analytics",
          tool_name: name,
          result: { ok: true, count: 42 },
        };
      },
    });

    // 1. ui/initialize returns host context and theme tokens
    const initHandled = await handler({
      source: fakeIframeWindow,
      data: { jsonrpc: "2.0", id: 1, method: "ui/initialize", nonce: validNonce },
    });
    assert.equal(initHandled, true);
    assert.equal(posted.length, 1);
    const initReply = posted[0] as { result: { hostContext: { connectorId: string } } };
    assert.equal(initReply.result.hostContext.connectorId, "eo-analytics");

    // 2. ui/notifications/size-changed clamps to 720px max
    await handler({
      source: fakeIframeWindow,
      data: {
        jsonrpc: "2.0",
        method: "ui/notifications/size-changed",
        params: { height: 2400 },
        nonce: validNonce,
      },
    });
    assert.deepEqual(heights, [720]);

    // 3. Cross-connector ui/call-tool is rejected client-side too
    await handler({
      source: fakeIframeWindow,
      data: {
        jsonrpc: "2.0",
        id: 2,
        method: "ui/call-tool",
        params: { connectorId: "other-connector", name: "steal" },
        nonce: validNonce,
      },
    });
    assert.equal(calledTools.length, 0);
    const crossReply = posted[1] as { error: { message: string } };
    assert.equal(crossReply.error.message, "MCP_APP_CROSS_CONNECTOR_DENIED");

    // 4. Same-connector ui/call-tool forwards to host callback
    await handler({
      source: fakeIframeWindow,
      data: {
        jsonrpc: "2.0",
        id: 3,
        method: "ui/call-tool",
        params: { name: "refresh_stats", arguments: { band: "VV" } },
        nonce: validNonce,
      },
    });
    assert.equal(calledTools.length, 1);
    assert.deepEqual(calledTools[0], { name: "refresh_stats", args: { band: "VV" } });
  });

  it("extracts valid ui:// cards from tool_round outputs and ignores invalid schemes", () => {
    const cards = extractMcpUiCardsFromToolRounds([
      {
        output: {
          ui_card: {
            connector_id: "eo-sar",
            resource_uri: "ui://eo-sar/coherence-chart",
            tool_name: "plot_coherence",
            display_mode: "aux_pane",
          },
        },
      },
      {
        output: {
          ui_card: {
            connector_id: "eo-sar",
            resource_uri: "https" + "://localhost/bad.html",
            tool_name: "bad_card",
          },
        },
      },
    ]);
    assert.equal(cards.length, 1);
    assert.equal(cards[0].connectorId, "eo-sar");
    assert.equal(cards[0].resourceUri, "ui://eo-sar/coherence-chart");
    assert.equal(cards[0].displayMode, "aux_pane");
  });

  it("rejects oversized ui/send-message payloads (> 4000 chars) with -32602", async () => {
    const fakeIframeWindow = { tag: "iframe" } as unknown as MessageEventSource;
    const validNonce = "abcdef0123456789abcdef0123456789";
    const posted: unknown[] = [];
    const stagedMessages: string[] = [];

    const handler = createMcpAppHostMessageHandler(() => fakeIframeWindow, {
      connectorId: "eo-analytics",
      resourceUri: "ui://eo-analytics/chart",
      nonce: validNonce,
      locale: "en",
      getThemeTokens: () => ({
        theme: "dark",
        colorScheme: "dark",
        variables: {},
      }),
      postToIframe: (payload) => posted.push(payload),
      onSendMessage: (text) => stagedMessages.push(text),
    });

    await handler({
      source: fakeIframeWindow,
      data: {
        jsonrpc: "2.0",
        id: 21,
        method: "ui/send-message",
        params: { text: "x".repeat(MCP_APP_MAX_SEND_MESSAGE_CHARS + 1) },
        nonce: validNonce,
      },
    });
    assert.equal(stagedMessages.length, 0);
    const errReply = posted[0] as { id: number; error: { code: number; message: string } };
    assert.equal(errReply.id, 21);
    assert.equal(errReply.error.code, -32602);

    await handler({
      source: fakeIframeWindow,
      data: {
        jsonrpc: "2.0",
        id: 22,
        method: "ui/send-message",
        params: { text: "Draft follow-up question" },
        nonce: validNonce,
      },
    });
    assert.deepEqual(stagedMessages, ["Draft follow-up question"]);
  });
});
