import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider } from "@/i18n";
import type { McpUiResourceMountResponse } from "@/lib/mcpAppBridge";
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
    html: "<!DOCTYPE html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'\"></head><body><div>Chart</div></body></html>",
    csp: "default-src 'none'; script-src 'unsafe-inline' 'nonce-0123456789abcdef0123456789abcdef'; style-src 'unsafe-inline'; img-src data: blob:; connect-src 'none'; form-action 'none'; frame-ancestors 'none'",
    nonce: SAMPLE_NONCE,
    mount_token: "mount-tok-1",
    cached: false,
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
  const view = render(
    <I18nProvider initialLocale="en">
      <McpAppFrame
        connectorId={mount.connector_id}
        resourceUri={mount.resource_uri}
        title="Coherence Inspector"
        preloadedMount={mount}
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
});

test("McpAppFrame gates mutating ui/call-tool behind PermissionMode approval banner", async () => {
  const mount = makeMount();
  const approvedCalls: Array<{ id: string; approved: boolean }> = [];

  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <McpAppFrame
        connectorId={mount.connector_id}
        resourceUri={mount.resource_uri}
        title="Coherence Inspector"
        preloadedMount={mount}
        onCallToolOverride={async () => ({
          status: "approval_required",
          approval_id: "appr-42",
          verdict: "ask",
          reason: "mutating tool requires explicit approval",
        })}
        onApproveToolOverride={async (approvalId, approved) => {
          approvedCalls.push({ id: approvalId, approved });
          return approved
            ? {
                status: "executed",
                verdict: "allow",
                result: { ok: true, exported: "coh.tif" },
              }
            : {
                status: "denied",
                verdict: "deny",
                reason: "User denied",
              };
        }}
      />
    </I18nProvider>,
  );

  const iframe = view.getByTestId("mcp-app-iframe") as HTMLIFrameElement;
  const { fakeWin, posted } = attachFakeIframeWindow(iframe);

  // Trigger mutating tool call from iframe
  dispatchIframeMessage(fakeWin, {
    jsonrpc: "2.0",
    id: 10,
    method: "ui/call-tool",
    nonce: SAMPLE_NONCE,
    params: { name: "export_geotiff", arguments: { band: "coh" } },
  });

  await waitFor(() => {
    assert.ok(view.queryByTestId("mcp-app-approval-banner") !== null);
  });

  // Approve tool call
  fireEvent.click(view.getByTestId("mcp-app-approval-allow"));
  await waitFor(() => {
    assert.equal(approvedCalls.length, 1);
    assert.deepEqual(approvedCalls[0], { id: "appr-42", approved: true });
    assert.equal(posted.length, 1);
  });

  const rpcReply = posted[0] as { id: number; result?: Record<string, unknown> };
  assert.equal(rpcReply.id, 10);
  assert.deepEqual(rpcReply.result, { ok: true, exported: "coh.tif" });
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
    <I18nProvider initialLocale="en">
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
