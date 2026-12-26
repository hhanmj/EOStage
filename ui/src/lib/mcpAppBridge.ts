/**
 * MCP Apps (`ui://`) Sandboxed Iframe JSON-RPC 2.0 Bridge.
 *
 * Security invariants:
 * - Strictly validates `event.source === expectedSource` (never accepts wildcard or parent messages).
 * - Strictly validates the host-issued 128-bit per-mount `nonce` on every inbound message.
 * - Enforces `80px..=720px` auto-height clamping with `160px` default skeleton height.
 * - Syncs EOStage Light/Dark `sp-*` CSS design tokens into the sandboxed iframe.
 */

export const MCP_APP_MIN_HEIGHT_PX = 80;
export const MCP_APP_MAX_HEIGHT_PX = 720;
export const MCP_APP_DEFAULT_HEIGHT_PX = 160;
export const MCP_APP_PROTOCOL_VERSION = "2025-03-26";
export const MCP_APP_MAX_SEND_MESSAGE_CHARS = 4000;

export type McpUiDisplayMode = "inline" | "aux_pane";

export interface McpUiCardRef {
  connectorId: string;
  resourceUri: string;
  toolName: string;
  displayMode: McpUiDisplayMode;
  title?: string;
}

export interface McpUiResourceMountResponse {
  mount_token: string;
  nonce: string;
  connector_id: string;
  resource_uri: string;
  mime_type: string;
  html: string;
  csp: string;
  sandbox_url?: string | null;
  from_cache: boolean;
}

export type McpAppCallStatus = "executed" | "approval_required" | "rejected";

export interface McpAppCallToolResponse {
  status: McpAppCallStatus;
  connector_id: string;
  tool_name: string;
  approval_id?: string | null;
  reason?: string | null;
  result?: unknown;
}

export interface McpResourceInfo {
  uri: string;
  name: string;
  description?: string | null;
  mime_type?: string | null;
}

export interface McpJsonRpcRequest {
  jsonrpc: "2.0";
  id?: string | number | null;
  method: string;
  params?: Record<string, unknown>;
  nonce?: string;
}

export interface McpJsonRpcResponse {
  jsonrpc: "2.0";
  id: string | number | null;
  nonce: string;
  result?: unknown;
  error?: {
    code: number;
    message: string;
    data?: unknown;
  };
}

export interface McpThemeTokens {
  theme: "light" | "dark";
  colorScheme: "light" | "dark";
  variables: Record<string, string>;
}

/**
 * Clamps any requested iframe height into the strict `[80, 720]` px range.
 * Invalid, NaN, or non-finite values fall back to `MCP_APP_DEFAULT_HEIGHT_PX` (160).
 */
export function clampMcpAppHeight(raw: unknown): number {
  if (typeof raw !== "number" || !Number.isFinite(raw)) {
    return MCP_APP_DEFAULT_HEIGHT_PX;
  }
  const rounded = Math.round(raw);
  if (rounded < MCP_APP_MIN_HEIGHT_PX) return MCP_APP_MIN_HEIGHT_PX;
  if (rounded > MCP_APP_MAX_HEIGHT_PX) return MCP_APP_MAX_HEIGHT_PX;
  return rounded;
}

/**
 * Strictly validates that a `ui://` URI uses the allowed scheme, has a non-empty
 * authority (rejecting `ui:///...`), and has no control characters, whitespace,
 * backslashes, dot/traversal segments, or percent-encoded traversal/control bytes.
 */
export function isValidMcpUiUri(raw: unknown): raw is string {
  if (typeof raw !== "string") return false;
  const trimmed = raw.trim();
  if (!trimmed.startsWith("ui://") || trimmed.length <= 5 || trimmed.length > 512) {
    return false;
  }
  if (/[\s\x00-\x1f\x7f\\]/.test(trimmed)) return false;
  const rest = trimmed.slice(5);
  const authorityEnd = rest.search(/[/?#]/);
  const authority = authorityEnd === -1 ? rest : rest.slice(0, authorityEnd);
  if (
    !authority ||
    authority === "." ||
    authority === ".." ||
    authority.includes("%") ||
    authority.includes("@")
  ) {
    return false;
  }
  for (let i = 0; i < trimmed.length; i += 1) {
    if (trimmed[i] === "%") {
      if (i + 2 >= trimmed.length) return false;
      const hex = trimmed.slice(i + 1, i + 3);
      if (!/^[0-9a-fA-F]{2}$/.test(hex)) return false;
      const decoded = parseInt(hex, 16);
      if (
        decoded <= 0x1f ||
        decoded === 0x7f ||
        decoded === 0x2e ||
        decoded === 0x2f ||
        decoded === 0x5c
      ) {
        return false;
      }
      i += 2;
    }
  }
  const pathOnly = rest.split(/[?#]/, 1)[0] ?? rest;
  if (pathOnly.split("/").some((seg) => seg === "." || seg === "..")) return false;
  return true;
}

/**
 * Derives a human-readable card title from a `ui://` resource URI or tool name.
 */
export function formatMcpCardTitle(resourceUri: string, toolName?: string): string {
  const cleanedTool = (toolName ?? "").trim();
  if (cleanedTool) {
    return cleanedTool
      .replace(/^mcp__[^_]+__/, "")
      .replace(/[_-]+/g, " ")
      .trim();
  }
  const withoutScheme = resourceUri.replace(/^ui:\/\//, "");
  const lastSeg = withoutScheme.split("/").filter(Boolean).pop() ?? withoutScheme;
  return lastSeg.replace(/[_-]+/g, " ").trim() || "MCP App";
}

/**
 * Builds Light/Dark EOStage `sp-*` theme variables to synchronize into a sandboxed
 * MCP App iframe via `ui/initialize` and `ui/notifications/theme-changed`.
 * Reads computed styles from `.sp-modern` (where EOStage scopes `--sp-*` variables)
 * with fallback to `document.documentElement`.
 */
export function buildMcpThemeTokens(isDark: boolean): McpThemeTokens {
  const styleEl =
    typeof document !== "undefined"
      ? (document.querySelector(".sp-modern") ?? document.documentElement)
      : null;
  const computed =
    styleEl && typeof window !== "undefined" ? window.getComputedStyle(styleEl) : null;
  const readVar = (name: string, fallback: string): string => {
    if (!computed) return fallback;
    const val = computed.getPropertyValue(name).trim();
    return val || fallback;
  };

  const theme: "light" | "dark" = isDark ? "dark" : "light";
  return {
    theme,
    colorScheme: theme,
    variables: {
      "--sp-canvas": readVar("--sp-canvas", isDark ? "#0f1115" : "#ffffff"),
      "--sp-surface": readVar("--sp-surface", isDark ? "#161920" : "#ffffff"),
      "--sp-surface-muted": readVar("--sp-surface-muted", isDark ? "#1d212a" : "#f9f9f9"),
      "--sp-card": readVar("--sp-card", isDark ? "#1b1f27" : "#f9f9f9"),
      "--sp-elevated": readVar("--sp-elevated", isDark ? "#222733" : "#ffffff"),
      "--sp-text": readVar("--sp-text", isDark ? "#f1f5f9" : "#0d0d0d"),
      "--sp-text-secondary": readVar("--sp-text-secondary", isDark ? "#a3adc2" : "#424242"),
      "--sp-text-muted": readVar("--sp-text-muted", isDark ? "#7c869b" : "#6e6e6e"),
      "--sp-line": readVar("--sp-line", isDark ? "rgba(255,255,255,0.14)" : "rgba(0,0,0,0.14)"),
      "--sp-accent": readVar("--sp-accent", isDark ? "#38bdf8" : "#007aff"),
      "--sp-accent-strong": readVar("--sp-accent-strong", isDark ? "#f8fafc" : "#0d0d0d"),
      "--sp-accent-fill": readVar("--sp-accent-fill", isDark ? "#0284c7" : "#0066d6"),
      "--sp-accent-ink": readVar("--sp-accent-ink", "#ffffff"),
      "--sp-hover": readVar("--sp-hover", isDark ? "rgba(255,255,255,0.06)" : "rgba(0,0,0,0.045)"),
    },
  };
}

/**
 * Constant-time-style string equality check for 128-bit hex nonces.
 */
function noncesEqual(a: unknown, b: string): boolean {
  if (typeof a !== "string" || !b || a.length !== b.length) {
    return false;
  }
  let diff = 0;
  for (let i = 0; i < a.length; i += 1) {
    diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  }
  return diff === 0;
}

/**
 * Validates that an inbound `MessageEvent` came strictly from the mounted iframe's
 * `contentWindow`, carries the exact host-issued 128-bit nonce, and is a JSON-RPC 2.0 object.
 */
export function isValidMcpBridgeMessageEvent(
  event: Pick<MessageEvent, "source" | "data">,
  expectedSource: MessageEventSource | null | undefined,
  expectedNonce: string,
): event is MessageEvent<McpJsonRpcRequest> {
  if (!expectedSource || !expectedNonce) return false;
  if (event.source !== expectedSource) return false;
  const data = event.data;
  if (!data || typeof data !== "object" || Array.isArray(data)) return false;
  const rec = data as Record<string, unknown>;
  if (rec.jsonrpc !== "2.0") return false;
  if (typeof rec.method !== "string" || rec.method.trim().length === 0) return false;
  if (!noncesEqual(rec.nonce, expectedNonce)) return false;
  return true;
}

export interface McpBridgeHostCallbacks {
  connectorId: string;
  resourceUri: string;
  nonce: string;
  locale: string;
  getThemeTokens: () => McpThemeTokens;
  postToIframe: (payload: unknown) => void;
  onResize: (clampedHeightPx: number) => void;
  onCallTool: (toolName: string, args: Record<string, unknown>) => Promise<McpAppCallToolResponse>;
  onToggleAuxPane?: (
    open: boolean,
    title?: string,
    options?: { action: "open" | "close" | "toggle"; resourceUri?: string },
  ) => void;
  onSendMessage?: (text: string) => void;
}

/**
 * Creates a strict JSON-RPC 2.0 host message handler for a single mounted MCP App iframe.
 */
export function createMcpAppHostMessageHandler(
  getExpectedSource: () => MessageEventSource | null | undefined,
  callbacks: McpBridgeHostCallbacks,
): (event: Pick<MessageEvent, "source" | "data">) => Promise<boolean> {
  const sendResult = (id: string | number | null | undefined, result: unknown) => {
    if (id === undefined) return;
    const resp: McpJsonRpcResponse = {
      jsonrpc: "2.0",
      id,
      nonce: callbacks.nonce,
      result,
    };
    callbacks.postToIframe(resp);
  };

  const sendError = (
    id: string | number | null | undefined,
    code: number,
    message: string,
  ) => {
    if (id === undefined) return;
    const resp: McpJsonRpcResponse = {
      jsonrpc: "2.0",
      id,
      nonce: callbacks.nonce,
      error: { code, message },
    };
    callbacks.postToIframe(resp);
  };

  return async (event: Pick<MessageEvent, "source" | "data">): Promise<boolean> => {
    if (!isValidMcpBridgeMessageEvent(event, getExpectedSource(), callbacks.nonce)) {
      return false;
    }

    const msg = event.data;
    const params =
      msg.params && typeof msg.params === "object" && !Array.isArray(msg.params)
        ? msg.params
        : {};

    switch (msg.method) {
      case "ui/initialize": {
        sendResult(msg.id ?? null, {
          protocolVersion: MCP_APP_PROTOCOL_VERSION,
          hostInfo: { name: "EOStage", version: "0.2.0" },
          hostContext: {
            connectorId: callbacks.connectorId,
            resourceUri: callbacks.resourceUri,
            locale: callbacks.locale,
            theme: callbacks.getThemeTokens(),
            displayModes: ["inline", "aux_pane"],
            minHeightPx: MCP_APP_MIN_HEIGHT_PX,
            maxHeightPx: MCP_APP_MAX_HEIGHT_PX,
          },
        });
        return true;
      }

      case "ui/notifications/size-changed": {
        const clamped = clampMcpAppHeight(params.height);
        callbacks.onResize(clamped);
        return true;
      }

      case "ui/call-tool": {
        const toolName = typeof params.name === "string" ? params.name.trim() : "";
        if (!toolName) {
          sendError(msg.id ?? null, -32602, "Missing tool name");
          return true;
        }
        // Defense-in-depth client-side same-connector check (enforced authoritatively in Rust too)
        if (
          typeof params.connectorId === "string" &&
          params.connectorId.trim().length > 0 &&
          params.connectorId.trim() !== callbacks.connectorId
        ) {
          sendError(msg.id ?? null, -32003, "MCP_APP_CROSS_CONNECTOR_DENIED");
          return true;
        }
        const args =
          params.arguments &&
          typeof params.arguments === "object" &&
          !Array.isArray(params.arguments)
            ? (params.arguments as Record<string, unknown>)
            : {};
        try {
          const outcome = await callbacks.onCallTool(toolName, args);
          if (outcome.status === "rejected") {
            sendError(msg.id ?? null, -32001, outcome.reason || "USER_REJECTED");
          } else {
            sendResult(msg.id ?? null, outcome.result ?? outcome);
          }
        } catch (err) {
          const message = err instanceof Error ? err.message : String(err);
          sendError(msg.id ?? null, -32000, message);
        }
        return true;
      }

      case "ui/toggle-aux-pane": {
        const rawAction = typeof params.action === "string" ? params.action.trim().toLowerCase() : "";
        const action: "open" | "close" | "toggle" =
          rawAction === "open" || rawAction === "close" || rawAction === "toggle"
            ? rawAction
            : params.open === false
              ? "close"
              : "open";
        const open = action !== "close";
        const title = typeof params.title === "string" ? params.title.trim() : undefined;
        const rawResourceUri =
          typeof params.resourceUri === "string" ? params.resourceUri.trim() : undefined;
        if (rawResourceUri !== undefined && !isValidMcpUiUri(rawResourceUri)) {
          sendError(msg.id ?? null, -32602, "MCP_UI_INVALID_URI");
          return true;
        }
        callbacks.onToggleAuxPane?.(open, title, { action, resourceUri: rawResourceUri });
        sendResult(msg.id, { ok: true, open, action, ...(rawResourceUri ? { resourceUri: rawResourceUri } : {}) });
        return true;
      }

      case "ui/send-message": {
        const text = typeof params.text === "string" ? params.text.trim() : "";
        if (!text) {
          sendError(msg.id ?? null, -32602, "Empty message text");
          return true;
        }
        if (text.length > MCP_APP_MAX_SEND_MESSAGE_CHARS) {
          sendError(
            msg.id ?? null,
            -32602,
            `Message text exceeds ${MCP_APP_MAX_SEND_MESSAGE_CHARS} character limit`,
          );
          return true;
        }
        callbacks.onSendMessage?.(text);
        sendResult(msg.id, { ok: true });
        return true;
      }

      default: {
        sendError(msg.id ?? null, -32601, `Unsupported method: ${msg.method}`);
        return true;
      }
    }
  };
}

/**
 * Extracts validated `ui://` MCP App card descriptors from `tool_round` items.
 */
export function extractMcpUiCardsFromToolRounds(
  rounds: ReadonlyArray<Record<string, unknown>>,
): McpUiCardRef[] {
  const seen = new Set<string>();
  const cards: McpUiCardRef[] = [];

  const inspectPayload = (obj: unknown) => {
    if (!obj || typeof obj !== "object" || Array.isArray(obj)) return;
    const rec = obj as Record<string, unknown>;
    const uiCard = rec.ui_card;
    if (uiCard && typeof uiCard === "object" && !Array.isArray(uiCard)) {
      const c = uiCard as Record<string, unknown>;
      const connectorId = typeof c.connector_id === "string" ? c.connector_id.trim() : "";
      const resourceUri = typeof c.resource_uri === "string" ? c.resource_uri.trim() : "";
      const toolName = typeof c.tool_name === "string" ? c.tool_name.trim() : "";
      const displayMode: McpUiDisplayMode =
        c.display_mode === "aux_pane" ? "aux_pane" : "inline";
      if (connectorId && isValidMcpUiUri(resourceUri)) {
        const key = `${connectorId}::${resourceUri}`;
        if (!seen.has(key)) {
          seen.add(key);
          cards.push({
            connectorId,
            resourceUri,
            toolName: toolName || "mcp_app",
            displayMode,
            title: formatMcpCardTitle(resourceUri, toolName),
          });
        }
      }
    }
  };

  for (const round of rounds) {
    inspectPayload(round);
    inspectPayload(round.output);
    inspectPayload(round.result);
    if (Array.isArray(round.calls)) {
      for (const call of round.calls) {
        if (call && typeof call === "object") {
          const c = call as Record<string, unknown>;
          inspectPayload(c);
          inspectPayload(c.output);
          inspectPayload(c.result);
        }
      }
    }
  }

  return cards;
}
