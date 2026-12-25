import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider } from "@/i18n";
import {
  extractMcpUiCardsFromToolRounds,
  type McpAppCallToolResponse,
  type McpUiResourceMountResponse,
} from "@/lib/mcpAppBridge";
import { classifyStreamEvents } from "@/shell/api/agentStreamLogic";
import { McpAppFrame } from "./McpAppFrame";
import { McpAuxPaneHost } from "./McpAuxPaneHost";

afterEach(() => {
  cleanup();
});

const SAMPLE_NONCE = "0123456789abcdef0123456789abcdef";

function makeMount(overrides?: Partial<McpUiResourceMountResponse>): McpUiResourceMountResponse {
  return {
    connector_id: "eo-viz",
    resource_uri: "ui://eo-viz/coherence-chart",
    mime_type: "text/html;profile=mcp-app",
    html: "<!DOCTYPE html><head><meta charset=\"utf-8\" /><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline'\"></head><body><div>Chart</div></body>",
    csp: "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; media-src 'none'; object-src 'none'; frame-src 'none'; form-action 'none'; base-uri 'none'",
    nonce: SAMPLE_NONCE,
    mount_token: "mount-tok-1",
    from_cache: false,
    ...overrides,
  };
}

function attachFakeIframeWindow(iframe: HTMLIFrameElement): {
  fakeWin: Window;
  posted: unknown[];
} {
  const posted: unknown[] = [];
  const fakeWin = {
    postMessage(payload: unknown) {
      posted.push(payload);
    },
  } as unknown as Window;
  Object.defineProperty(iframe, "contentWindow", {
    configurable: true,
    value: fakeWin,
  });
  return { fakeWin, posted };
}

function dispatchIframeMessage(source: unknown, data: unknown): void {
  const ev = new window.MessageEvent("message", { data });
  Object.defineProperty(ev, "source", { configurable: true, value: source });
  window.dispatchEvent(ev);
}

test("McpAppFrame enforces strict iframe sandbox without allow-same-origin and clamps height 80..720px", async () => {
  const mount = makeMount();
  const unmountedTokens: string[] = [];
  const view = render(
    <I18nProvider>
      <McpAppFrame
        connectorId={mount.connector_id}
        resourceUri={mount.resource_uri}
        title="Coherence Inspector"
        preloadedMount={mount}
        onUnmountOverride={(tok) => {
          unmountedTokens.push(tok);
        }}
      />
    </I18nProvider>,
  );

  const iframe = view.getByTestId("mcp-app-iframe") as HTMLIFrameElement;
  assert.equal(iframe.getAttribute("sandbox"), "allow-scripts");
  assert.ok(!(iframe.getAttribute("sandbox") ?? "").includes("allow-same-origin"));
  assert.equal(iframe.getAttribute("referrerpolicy"), "no-referrer");
  assert.ok((iframe.getAttribute("srcdoc") ?? "").includes("Content-Security-Policy"));

  const { fakeWin, posted } = attachFakeIframeWindow(iframe);

  // Wrong source must be ignored
  dispatchIframeMessage(
    {},
    {
      jsonrpc: "2.0",
      id: 1,
      method: "ui/initialize",
      nonce: SAMPLE_NONCE,
    },
  );
  assert.equal(posted.length, 0);

  // Wrong nonce from the right source must be ignored
  dispatchIframeMessage(fakeWin, {
    jsonrpc: "2.0",
    id: 2,
    method: "ui/initialize",
    nonce: "ffffffffffffffffffffffffffffffff",
  });
  assert.equal(posted.length, 0);

  // Valid ui/initialize returns host capabilities + theme + nonce
  dispatchIframeMessage(fakeWin, {
    jsonrpc: "2.0",
    id: 3,
    method: "ui/initialize",
    nonce: SAMPLE_NONCE,
  });
  await waitFor(() => {
    assert.equal(posted.length, 1);
  });
  const initReply = posted[0] as Record<string, unknown>;
  assert.equal(initReply.id, 3);
  assert.equal(initReply.nonce, SAMPLE_NONCE);

  // Size clamping: below min (20 -> 80)
  dispatchIframeMessage(fakeWin, {
    jsonrpc: "2.0",
    method: "ui/notifications/size-changed",
    nonce: SAMPLE_NONCE,
    params: { height: 20 },
  });
  await waitFor(() => {
    assert.equal(iframe.style.height, "80px");
  });

  // Size clamping: valid (420 -> 420)
  dispatchIframeMessage(fakeWin, {
    jsonrpc: "2.0",
    method: "ui/notifications/size-changed",
    nonce: SAMPLE_NONCE,
    params: { height: 420 },
  });
  await waitFor(() => {
    assert.equal(iframe.style.height, "420px");
  });

  // Size clamping: above max (1600 -> 720)
  dispatchIframeMessage(fakeWin, {
    jsonrpc: "2.0",
    method: "ui/notifications/size-changed",
    nonce: SAMPLE_NONCE,
    params: { height: 1600 },
  });
  await waitFor(() => {
    assert.equal(iframe.style.height, "720px");
  });

  // Unmounting cleans up the Rust mount session token
  view.unmount();
  assert.deepEqual(unmountedTokens, ["mount-tok-1"]);
});

test("McpAppFrame queues concurrent mutating ui/call-tool approvals FIFO without overwriting", async () => {
  const mount = makeMount();
  const approvedCalls: Array<{ id: string; approved: boolean }> = [];
  let seq = 0;

  const view = render(
    <I18nProvider>
      <McpAppFrame
        connectorId={mount.connector_id}
        resourceUri={mount.resource_uri}
        title="Coherence Inspector"
        preloadedMount={mount}
        approvalSettlementMs={0}
        onCallToolOverride={async (_mountToken, cid, toolName): Promise<McpAppCallToolResponse> => {
          seq += 1;
          return {
            status: "approval_required",
            connector_id: cid,
            tool_name: toolName,
            approval_id: `appr-${seq}`,
            reason: "TOOL_REQUIRES_CONFIRM",
          };
        }}
        onApproveToolOverride={async (approvalId, approved): Promise<McpAppCallToolResponse> => {
          approvedCalls.push({ id: approvalId, approved });
          return approved
            ? {
                status: "executed",
                connector_id: mount.connector_id,
                tool_name: approvalId === "appr-1" ? "export_geotiff" : "delete_scene",
                result: { ok: true, id: approvalId },
              }
            : {
                status: "rejected",
                connector_id: mount.connector_id,
                tool_name: "delete_scene",
                approval_id: approvalId,
                reason: "USER_REJECTED",
              };
        }}
      />
    </I18nProvider>,
  );

  const iframe = view.getByTestId("mcp-app-iframe") as HTMLIFrameElement;
  const { fakeWin, posted } = attachFakeIframeWindow(iframe);

  // Fire TWO concurrent mutating tool calls from the iframe
  dispatchIframeMessage(fakeWin, {
    jsonrpc: "2.0",
    id: 10,
    method: "ui/call-tool",
    nonce: SAMPLE_NONCE,
    params: { name: "export_geotiff", arguments: { band: "coh" } },
  });
  dispatchIframeMessage(fakeWin, {
    jsonrpc: "2.0",
    id: 11,
    method: "ui/call-tool",
    nonce: SAMPLE_NONCE,
    params: { name: "delete_scene", arguments: { id: "s-9" } },
  });

  // First approval remains active while second is queued (+1 badge)
  await waitFor(() => {
    const banner = view.getByTestId("mcp-app-approval-banner");
    assert.equal(banner.getAttribute("data-approval-id"), "appr-1");
    assert.equal(banner.getAttribute("data-queue-length"), "2");
  });

  // Approve first call
  fireEvent.click(view.getByTestId("mcp-app-approval-allow"));
  await waitFor(() => {
    const banner = view.getByTestId("mcp-app-approval-banner");
    assert.equal(banner.getAttribute("data-approval-id"), "appr-2");
    assert.equal(banner.getAttribute("data-queue-length"), "1");
  });

  // Reject second call
  fireEvent.click(view.getByTestId("mcp-app-approval-deny"));
  await waitFor(() => {
    assert.equal(view.queryByTestId("mcp-app-approval-banner"), null);
    assert.equal(posted.length, 2);
  });

  assert.deepEqual(approvedCalls, [
    { id: "appr-1", approved: true },
    { id: "appr-2", approved: false },
  ]);
  const firstReply = posted[0] as { id: number; result?: Record<string, unknown> };
  const secondReply = posted[1] as { id: number; error?: { code: number; message: string } };
  assert.equal(firstReply.id, 10);
  assert.deepEqual(firstReply.result, { ok: true, id: "appr-1" });
  assert.equal(secondReply.id, 11);
  assert.equal(secondReply.error?.message, "USER_REJECTED");
});

test("classifyStreamEvents preserves ui_card end-to-end into extractMcpUiCardsFromToolRounds including aux_pane", () => {
  const items = classifyStreamEvents([
    {
      seq: 1,
      kind: "tool_round",
      payload: {
        run_id: "run-1",
        call_id: "call-1",
        tool_id: "mcp__eo_viz__render_chart",
        status: "done",
        ui_card: {
          connector_id: "eo-viz",
          resource_uri: "ui://eo-viz/coherence-chart",
          tool_name: "render_chart",
          display_mode: "aux_pane",
        },
      },
    },
  ]);

  assert.equal(items.length, 1);
  assert.equal(items[0].kind, "tool_group");
  if (items[0].kind === "tool_group") {
    const cards = extractMcpUiCardsFromToolRounds(items[0].rounds);
    assert.equal(cards.length, 1);
    assert.equal(cards[0].connectorId, "eo-viz");
    assert.equal(cards[0].resourceUri, "ui://eo-viz/coherence-chart");
    assert.equal(cards[0].displayMode, "aux_pane");
  }
});

test("McpAuxPaneHost keeps inactive aux tabs hidden-mounted and shows active tab", () => {
  const tabs = [
    {
      id: "aux:eo-viz::ui://eo-viz/a" as const,
      connectorId: "eo-viz",
      resourceUri: "ui://eo-viz/a",
      title: "Card A",
      lastAccessedAt: 100,
    },
    {
      id: "aux:eo-viz::ui://eo-viz/b" as const,
      connectorId: "eo-viz",
      resourceUri: "ui://eo-viz/b",
      title: "Card B",
      lastAccessedAt: 200,
    },
  ];

  const view = render(
    <I18nProvider>
      <McpAuxPaneHost
        tabs={tabs}
        activeTabId={tabs[1].id}
        visible={true}
        onCloseTab={() => {}}
      />
    </I18nProvider>,
  );

  const panelA = view.getByTestId(`mcp-aux-pane-panel-${tabs[0].id}`);
  const panelB = view.getByTestId(`mcp-aux-pane-panel-${tabs[1].id}`);
  assert.ok(panelA.className.includes("hidden"));
  assert.ok(panelB.className.includes("flex"));
});

test("McpAppFrame synchronously resets click-settlement guard across appr-1 -> appr-2 transition", async () => {
  const mount = makeMount();
  const approvedCalls: Array<{ id: string; approved: boolean }> = [];
  let seq = 0;

  const view = render(
    <I18nProvider>
      <McpAppFrame
        connectorId={mount.connector_id}
        resourceUri={mount.resource_uri}
        title="Settlement Guard"
        preloadedMount={mount}
        approvalSettlementMs={80}
        onCallToolOverride={async (_mountToken, cid, toolName): Promise<McpAppCallToolResponse> => {
          seq += 1;
          return {
            status: "approval_required",
            connector_id: cid,
            tool_name: toolName,
            approval_id: `appr-${seq}`,
            reason: "TOOL_REQUIRES_CONFIRM",
          };
        }}
        onApproveToolOverride={async (approvalId, approved): Promise<McpAppCallToolResponse> => {
          approvedCalls.push({ id: approvalId, approved });
          return {
            status: "executed",
            connector_id: mount.connector_id,
            tool_name: "mutate",
            result: { ok: true },
          };
        }}
      />
    </I18nProvider>,
  );

  const iframe = view.getByTestId("mcp-app-iframe") as HTMLIFrameElement;
  const { fakeWin } = attachFakeIframeWindow(iframe);

  dispatchIframeMessage(fakeWin, {
    jsonrpc: "2.0",
    id: 30,
    method: "ui/call-tool",
    nonce: SAMPLE_NONCE,
    params: { name: "mutate_a", arguments: {} },
  });
  dispatchIframeMessage(fakeWin, {
    jsonrpc: "2.0",
    id: 31,
    method: "ui/call-tool",
    nonce: SAMPLE_NONCE,
    params: { name: "mutate_b", arguments: {} },
  });

  await waitFor(() => {
    const banner = view.getByTestId("mcp-app-approval-banner");
    assert.equal(banner.getAttribute("data-approval-id"), "appr-1");
  });

  // Immediately disabled before settlement window elapses
  const allowBtn = view.getByTestId("mcp-app-approval-allow") as HTMLButtonElement;
  assert.equal(allowBtn.disabled, true);

  // Wait for appr-1 to settle, then approve it
  await waitFor(() => {
    assert.equal((view.getByTestId("mcp-app-approval-allow") as HTMLButtonElement).disabled, false);
  });
  fireEvent.click(view.getByTestId("mcp-app-approval-allow"));

  // As soon as appr-2 becomes active, Allow MUST be disabled synchronously on that render
  await waitFor(() => {
    const banner = view.getByTestId("mcp-app-approval-banner");
    assert.equal(banner.getAttribute("data-approval-id"), "appr-2");
    assert.equal((view.getByTestId("mcp-app-approval-allow") as HTMLButtonElement).disabled, true);
  });
  // Clicking while disabled must NOT invoke appr-2
  fireEvent.click(view.getByTestId("mcp-app-approval-allow"));
  assert.deepEqual(approvedCalls, [{ id: "appr-1", approved: true }]);
});

test("McpAppFrame ui/send-message stages text into composer draft and never auto-submits agent.send", async () => {
  const mount = makeMount();
  let agentSendCalls = 0;

  function ComposerHarness() {
    const [draft, setDraft] = React.useState("");
    const textareaRef = React.useRef<HTMLTextAreaElement | null>(null);
    return (
      <I18nProvider>
        <McpAppFrame
          connectorId={mount.connector_id}
          resourceUri={mount.resource_uri}
          title="Draft Staging"
          preloadedMount={mount}
          onSendMessage={(text) => {
            setDraft((prev) => (prev.trim().length > 0 ? `${prev}\n${text}` : text));
            textareaRef.current?.focus();
          }}
        />
        <textarea ref={textareaRef} data-testid="composer-draft" value={draft} readOnly />
        <button
          type="button"
          data-testid="composer-send"
          onClick={() => {
            agentSendCalls += 1;
          }}
        >
          Send
        </button>
      </I18nProvider>
    );
  }

  const view = render(<ComposerHarness />);
  const iframe = view.getByTestId("mcp-app-iframe") as HTMLIFrameElement;
  const { fakeWin, posted } = attachFakeIframeWindow(iframe);

  dispatchIframeMessage(fakeWin, {
    jsonrpc: "2.0",
    id: 40,
    method: "ui/send-message",
    nonce: SAMPLE_NONCE,
    params: { text: "Inspect coherence anomaly around AOI-2" },
  });

  await waitFor(() => {
    const textarea = view.getByTestId("composer-draft") as HTMLTextAreaElement;
    assert.equal(textarea.value, "Inspect coherence anomaly around AOI-2");
  });
  assert.equal(agentSendCalls, 0);
  assert.equal(posted.length, 1);
});

test("McpAppFrame renders isolated loopback sandbox_url via src without srcdoc and preserves allow-scripts sandbox", () => {
  const sandboxUrl = [
    "http:",
    "",
    "127.0.0.1:43210",
    "mcp-app-frame",
    "0123456789abcdef0123456789abcdef",
  ].join("/");
  const mount: McpUiResourceMountResponse = {
    ...makeMount(),
    sandbox_url: sandboxUrl,
  };

  const view = render(
    <I18nProvider>
      <McpAppFrame
        connectorId={mount.connector_id}
        resourceUri={mount.resource_uri}
        title="Isolated Sandbox"
        preloadedMount={mount}
      />
    </I18nProvider>,
  );

  const iframe = view.getByTestId("mcp-app-iframe") as HTMLIFrameElement;
  assert.equal(iframe.getAttribute("src"), sandboxUrl);
  assert.equal(iframe.getAttribute("srcdoc"), null);
  assert.equal(iframe.getAttribute("sandbox"), "allow-scripts");
  assert.equal(iframe.getAttribute("referrerpolicy"), "no-referrer");
});

test("McpAppFrame ui/call-tool forwards top-level MCP content, structuredContent, and isError directly to iframe", async () => {
  const mount = makeMount();

  const view = render(
    <I18nProvider>
      <McpAppFrame
        connectorId={mount.connector_id}
        resourceUri={mount.resource_uri}
        title="Direct MCP Result"
        preloadedMount={mount}
        onCallToolOverride={async (_mountToken, cid, toolName): Promise<McpAppCallToolResponse> => ({
          status: "executed",
          connector_id: cid,
          tool_name: toolName,
          result: {
            content: [{ type: "text", text: "AOI coherence computed" }],
            structuredContent: { coherence: 0.91, pairs: 6 },
            isError: false,
          },
        })}
      />
    </I18nProvider>,
  );

  const iframe = view.getByTestId("mcp-app-iframe") as HTMLIFrameElement;
  const { fakeWin, posted } = attachFakeIframeWindow(iframe);

  dispatchIframeMessage(fakeWin, {
    jsonrpc: "2.0",
    id: 77,
    method: "ui/call-tool",
    nonce: SAMPLE_NONCE,
    params: { name: "inspect_aoi", arguments: { id: "aoi-1" } },
  });

  await waitFor(() => {
    assert.equal(posted.length, 1);
  });

  const reply = posted[0] as {
    jsonrpc: string;
    id: number;
    nonce: string;
    result: {
      content?: Array<{ type: string; text: string }>;
      structuredContent?: { coherence: number; pairs: number };
      isError?: boolean;
      ok?: boolean;
    };
  };
  assert.equal(reply.jsonrpc, "2.0");
  assert.equal(reply.id, 77);
  assert.equal(reply.nonce, SAMPLE_NONCE);
  assert.deepEqual(reply.result.content, [{ type: "text", text: "AOI coherence computed" }]);
  assert.deepEqual(reply.result.structuredContent, { coherence: 0.91, pairs: 6 });
  assert.equal(reply.result.isError, false);
  assert.equal(reply.result.ok, undefined);
});
