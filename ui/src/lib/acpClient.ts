/**
 * Lightweight Tauri IPC client and read-only TypeScript contract for EOStage's
 * local ACP Host (`src-tauri/src/acp_host.rs`).
 *
 * Strictly 1:1 aligned with the 7 `acp_*` Tauri commands and the session-scoped
 * streaming/permission/map/AOI/search events (`acp:session-update`,
 * `acp:permission-request`, `acp:map-layer-load`, `acp:aoi-changed`,
 * `acp:search-updated`).
 */

import { explainErrorCode } from "../shell/api/errorExplanations.ts";

export type AcpUnlistenFn = () => void;

export const ACP_EVENT_SESSION_UPDATE = "acp:session-update" as const;
export const ACP_EVENT_PERMISSION_REQUEST = "acp:permission-request" as const;
export const ACP_EVENT_MAP_LAYER_LOAD = "acp:map-layer-load" as const;
export const ACP_EVENT_AOI_CHANGED = "acp:aoi-changed" as const;
export const ACP_EVENT_SEARCH_UPDATED = "acp:search-updated" as const;

/**
 * Formats a Tauri `ShellError` plain object (or standard Error/string) returned
 * by `acp_*` IPC commands into a human-readable message.
 * Priority: localized `err.code` explanation + parsed `JSON.parse(err.context).detail`
 * > `detail` > `err.message` > `fallback`.
 */
export function formatAcpShellError(err: unknown, fallback: string): string {
  if (err && typeof err === "object" && !(err instanceof Error)) {
    const rec = err as Record<string, unknown>;
    const code = typeof rec.code === "string" ? rec.code.trim() : "";
    const explained = code ? explainErrorCode(code) : null;

    let detail = "";
    const rawContext = rec.context;
    if (typeof rawContext === "string" && rawContext.trim()) {
      try {
        const parsed = JSON.parse(rawContext) as Record<string, unknown> | null;
        if (parsed && typeof parsed === "object" && typeof parsed.detail === "string") {
          detail = parsed.detail.trim();
        }
      } catch {
        /* ignore non-JSON context */
      }
    } else if (rawContext && typeof rawContext === "object") {
      const ctxRec = rawContext as Record<string, unknown>;
      if (typeof ctxRec.detail === "string") {
        detail = ctxRec.detail.trim();
      }
    }

    const rawMessage = typeof rec.message === "string" ? rec.message.trim() : "";

    if (explained && detail && detail !== explained) {
      return `${explained}: ${detail}`;
    }
    if (explained) {
      return explained;
    }
    if (detail) {
      return detail;
    }
    if (rawMessage) {
      return rawMessage;
    }
    return fallback;
  }

  if (err instanceof Error) {
    const msg = err.message.trim();
    return msg || fallback;
  }
  if (typeof err === "string") {
    const msg = err.trim();
    return msg || fallback;
  }
  return fallback;
}

export type AcpAdapterId =
  | "gemini_cli"
  | "claude_code"
  | "codex_cli"
  | "open_code"
  | "custom";

export type AcpHealthStatus =
  | "ready"
  | "auth_required"
  | "missing_adapter"
  | "not_installed"
  | "error";

export type AcpPermissionMode = "confirm_changes" | "auto_approve";

export type AcpPermissionDecisionKind = "allow" | "reject" | "cancel";

export type AcpPermissionOptionKind =
  | "allow_once"
  | "allow_always"
  | "reject_once"
  | "reject_always";

export interface AcpDiscoveredAdapter {
  adapterId: AcpAdapterId;
  displayName: string;
  status: AcpHealthStatus;
  executable?: string;
  args: string[];
  shimPath?: string;
  detail?: string;
}

export interface AcpProbeAdapterRequest {
  adapterId: AcpAdapterId;
  customExecutable?: string;
  customArgs?: string[];
  timeoutMs?: number;
}

export interface AcpProbeAdapterResponse {
  adapterId: AcpAdapterId;
  status: AcpHealthStatus;
  latencyMs: number;
  detail?: string;
  protocolVersion?: number;
  agentName?: string;
  agentVersion?: string;
  supportsHttpMcp: boolean;
  supportsSseMcp: boolean;
  resolvedExecutable?: string;
  resolvedArgs?: string[];
}

export interface AcpSessionStartRequest {
  adapterId: AcpAdapterId;
  workspaceRoot: string;
  permissionMode?: AcpPermissionMode;
  customExecutable?: string;
  customArgs?: string[];
  injectBuiltinMcp?: boolean;
}

export interface AcpSessionStartResponse {
  sessionId: string;
  agentSessionId: string;
  adapterId: AcpAdapterId;
  workspaceRoot: string;
  protocolVersion: number;
  mcpInjected: boolean;
  mcpTransport?: string;
  mcpPort?: number;
}

export interface AcpSessionPromptRequest {
  sessionId: string;
  text: string;
}

export interface AcpSessionPromptResponse {
  sessionId: string;
  stopReason: string;
}

export interface AcpSessionCancelRequest {
  sessionId: string;
}

export interface AcpRespondPermissionRequest {
  sessionId: string;
  requestId: string;
  decision: AcpPermissionDecisionKind;
  optionId?: string;
  reason?: string;
}

export interface AcpSessionCloseRequest {
  sessionId: string;
}

export interface AcpContentBlock {
  type: string;
  text?: string;
  [key: string]: unknown;
}

export interface AcpToolCallContent {
  type: "content" | "diff" | "terminal" | string;
  content?: AcpContentBlock;
  path?: string;
  oldText?: string | null;
  newText?: string;
  terminalId?: string;
  [key: string]: unknown;
}

export interface AcpSessionUpdatePayload {
  sessionUpdate: string;
  content?: AcpContentBlock | AcpToolCallContent[] | null;
  toolCallId?: string;
  title?: string;
  status?: string;
  [key: string]: unknown;
}

export interface AcpSessionUpdateEvent {
  sessionId: string;
  agentSessionId: string;
  update: AcpSessionUpdatePayload;
}

export interface AcpPermissionOption {
  optionId: string;
  name: string;
  kind: AcpPermissionOptionKind | string;
}

export interface AcpPermissionRequestEvent {
  sessionId: string;
  requestId: string;
  source: "acp" | "mcp" | string;
  title: string;
  riskLevel: string;
  summary: string;
  toolName?: string;
  parametersPreview?: Record<string, unknown>;
  options: AcpPermissionOption[];
  inputSha256?: string;
  estimatedBytes?: number;
}

export interface AcpMapLayerSpec {
  layerId: string;
  title: string;
  sourcePath: string;
  sourceRelPath?: string;
  layerKind: string;
  opacity: number;
  flyTo: boolean;
  bbox?: [number, number, number, number] | null;
}

export interface AcpMapLayerLoadEvent {
  source: string;
  sessionId: string;
  mapScope: string;
  layer: AcpMapLayerSpec;
}

export interface AcpWorkingAoiSpec {
  state: string;
  source_kind: string;
  geometry: Record<string, unknown>;
  bbox: [number, number, number, number] | number[];
  crs: string;
  display_name: string;
}

export interface AcpAoiChangedEvent {
  source: string;
  session_id: string;
  map_scope: string;
  working_aoi: AcpWorkingAoiSpec;
}

export interface AcpSearchUpdatedEvent {
  source: string;
  session_id: string;
  map_scope: string;
  batch_id: string;
  aoi_name: string;
  total_items: number;
}

export type AcpInvoker = <T>(
  cmd: string,
  args?: Record<string, unknown>,
) => Promise<T>;

export type AcpEventListener = <T>(
  event: string,
  handler: (event: { payload: T }) => void,
) => Promise<AcpUnlistenFn>;

const defaultInvoke: AcpInvoker = async <T>(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<T> => {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(cmd, args);
};

const defaultListen: AcpEventListener = async <T>(
  event: string,
  handler: (event: { payload: T }) => void,
): Promise<AcpUnlistenFn> => {
  const { listen } = await import("@tauri-apps/api/event");
  return listen<T>(event, handler);
};

export async function acpDiscoverAdapters(
  invoker: AcpInvoker = defaultInvoke,
): Promise<AcpDiscoveredAdapter[]> {
  return invoker<AcpDiscoveredAdapter[]>("acp_discover_adapters");
}

export async function acpProbeAdapter(
  request: AcpProbeAdapterRequest,
  invoker: AcpInvoker = defaultInvoke,
): Promise<AcpProbeAdapterResponse> {
  return invoker<AcpProbeAdapterResponse>("acp_probe_adapter", { request });
}

export async function acpSessionStart(
  request: AcpSessionStartRequest,
  invoker: AcpInvoker = defaultInvoke,
): Promise<AcpSessionStartResponse> {
  return invoker<AcpSessionStartResponse>("acp_session_start", { request });
}

export async function acpSessionPrompt(
  request: AcpSessionPromptRequest,
  invoker: AcpInvoker = defaultInvoke,
): Promise<AcpSessionPromptResponse> {
  return invoker<AcpSessionPromptResponse>("acp_session_prompt", { request });
}

export async function acpSessionCancel(
  request: AcpSessionCancelRequest,
  invoker: AcpInvoker = defaultInvoke,
): Promise<void> {
  await invoker<void>("acp_session_cancel", { request });
}

export async function acpRespondPermission(
  request: AcpRespondPermissionRequest,
  invoker: AcpInvoker = defaultInvoke,
): Promise<void> {
  await invoker<void>("acp_respond_permission", { request });
}

export async function acpSessionClose(
  request: AcpSessionCloseRequest,
  invoker: AcpInvoker = defaultInvoke,
): Promise<void> {
  await invoker<void>("acp_session_close", { request });
}

/**
 * Subscribe to `acp:session-update` events, optionally filtered to a single `sessionId`.
 */
export async function onAcpSessionUpdate(
  handler: (event: AcpSessionUpdateEvent) => void,
  options?: { sessionId?: string; listener?: AcpEventListener },
): Promise<AcpUnlistenFn> {
  const listenFn = options?.listener ?? defaultListen;
  const targetSessionId = options?.sessionId;
  return listenFn<AcpSessionUpdateEvent>(ACP_EVENT_SESSION_UPDATE, (ev) => {
    if (targetSessionId && ev.payload.sessionId !== targetSessionId) {
      return;
    }
    handler(ev.payload);
  });
}

/**
 * Subscribe to `acp:permission-request` events, optionally filtered to a single `sessionId`.
 */
export async function onAcpPermissionRequest(
  handler: (event: AcpPermissionRequestEvent) => void,
  options?: { sessionId?: string; listener?: AcpEventListener },
): Promise<AcpUnlistenFn> {
  const listenFn = options?.listener ?? defaultListen;
  const targetSessionId = options?.sessionId;
  return listenFn<AcpPermissionRequestEvent>(
    ACP_EVENT_PERMISSION_REQUEST,
    (ev) => {
      if (targetSessionId && ev.payload.sessionId !== targetSessionId) {
        return;
      }
      handler(ev.payload);
    },
  );
}

/**
 * Subscribe to `acp:map-layer-load` events, optionally filtered to a single `sessionId`.
 */
export async function onAcpMapLayerLoad(
  handler: (event: AcpMapLayerLoadEvent) => void,
  options?: { sessionId?: string; listener?: AcpEventListener },
): Promise<AcpUnlistenFn> {
  const listenFn = options?.listener ?? defaultListen;
  const targetSessionId = options?.sessionId;
  return listenFn<AcpMapLayerLoadEvent>(ACP_EVENT_MAP_LAYER_LOAD, (ev) => {
    if (targetSessionId && ev.payload.sessionId !== targetSessionId) {
      return;
    }
    handler(ev.payload);
  });
}

/**
 * Subscribe to `acp:aoi-changed` events, optionally filtered to a single `sessionId`.
 */
export async function onAcpAoiChanged(
  handler: (event: AcpAoiChangedEvent) => void,
  options?: { sessionId?: string; listener?: AcpEventListener },
): Promise<AcpUnlistenFn> {
  const listenFn = options?.listener ?? defaultListen;
  const targetSessionId = options?.sessionId;
  return listenFn<AcpAoiChangedEvent>(ACP_EVENT_AOI_CHANGED, (ev) => {
    if (targetSessionId && ev.payload.session_id !== targetSessionId) {
      return;
    }
    handler(ev.payload);
  });
}

/**
 * Subscribe to `acp:search-updated` events, optionally filtered to a single `sessionId`.
 */
export async function onAcpSearchUpdated(
  handler: (event: AcpSearchUpdatedEvent) => void,
  options?: { sessionId?: string; listener?: AcpEventListener },
): Promise<AcpUnlistenFn> {
  const listenFn = options?.listener ?? defaultListen;
  const targetSessionId = options?.sessionId;
  return listenFn<AcpSearchUpdatedEvent>(ACP_EVENT_SEARCH_UPDATED, (ev) => {
    if (targetSessionId && ev.payload.session_id !== targetSessionId) {
      return;
    }
    handler(ev.payload);
  });
}
