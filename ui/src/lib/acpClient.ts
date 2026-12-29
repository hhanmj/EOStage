/**
 * Lightweight Tauri IPC client and read-only TypeScript contract for EOStage's
 * local ACP Host (`src-tauri/src/acp_host.rs`).
 *
 * Strictly 1:1 aligned with all 15 `acp_*` Tauri commands and the session-scoped
 * streaming/permission/install/models/question/map/AOI/search events.
 */

import { explainErrorCode } from "../shell/api/errorExplanations.ts";

export type AcpUnlistenFn = () => void;

export const ACP_EVENT_SESSION_UPDATE = "acp:session-update" as const;
export const ACP_EVENT_PERMISSION_REQUEST = "acp:permission-request" as const;
export const ACP_EVENT_INSTALL_PROGRESS = "acp:install-progress" as const;
export const ACP_EVENT_MODELS_CHANGED = "acp:models-changed" as const;
export const ACP_EVENT_QUESTION = "acp:question" as const;
export const ACP_EVENT_MAP_LAYER_LOAD = "acp:map-layer-load" as const;
export const ACP_EVENT_AOI_CHANGED = "acp:aoi-changed" as const;
export const ACP_EVENT_SEARCH_UPDATED = "acp:search-updated" as const;

/**
 * Fixed session ID emitted by the Rust external MCP host bridge
 * (`EXTERNAL_MCP_HOST_SESSION_ID` in `src-tauri/src/acp_host.rs`) when an
 * external MCP client (Claude Desktop, Cursor, Codex CLI, etc.) invokes
 * `eostage_load_map_layer` without an active in-app ACP session.
 */
export const EXTERNAL_MCP_HOST_SESSION_ID = "eostage-external-mcp-host" as const;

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

    if (code === "ACP_NODE_RUNTIME_MISSING" && explained) {
      return explained;
    }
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
  npmPackage?: string;
  installable?: boolean;
}

export interface AcpDiscoverAdaptersResponse {
  adapters: AcpDiscoveredAdapter[];
  npmAvailable: boolean;
  nodeAvailable: boolean;
}

export type AcpDiscoverAdaptersWireResult =
  | AcpDiscoverAdaptersResponse
  | AcpDiscoveredAdapter[];

export interface AcpInstallAdapterRequest {
  adapterId: AcpAdapterId;
  packageName?: string;
  timeoutMs?: number;
}

export interface AcpInstallAdapterResponse {
  adapterId: AcpAdapterId;
  packageName: string;
  usedUserPrefix: boolean;
  prefixDir?: string;
  exitCode: number;
  elapsedMs: number;
  stdoutTail: string;
  stderrTail: string;
  adapters: AcpDiscoveredAdapter[];
}

export interface AcpInstallProgressEvent {
  adapterId: AcpAdapterId;
  packageName: string;
  stage:
    | "starting"
    | "installing"
    | "fallback_user_prefix"
    | "completed"
    | "failed"
    | string;
  line: string;
  progressPct?: number;
}

export interface AcpModelInfo {
  modelId: string;
  name?: string;
  description?: string;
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
  workspaceId?: string;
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
  currentModelId?: string;
  availableModels?: AcpModelInfo[];
  supportsLoadSession?: boolean;
  historySessionId?: string;
}

export interface AcpSessionSetModelRequest {
  sessionId: string;
  modelId: string;
}

export interface AcpSessionSetModelResponse {
  sessionId: string;
  currentModelId?: string;
  availableModels: AcpModelInfo[];
}

export interface AcpModelsChangedEvent {
  sessionId: string;
  agentSessionId: string;
  currentModelId?: string;
  availableModels: AcpModelInfo[];
}

export interface AcpQuestionOptionDto {
  id: string;
  label: string;
  description?: string;
}

export interface AcpQuestionItemDto {
  id: string;
  header?: string;
  question: string;
  multiSelect: boolean;
  allowFreeText: boolean;
  options: AcpQuestionOptionDto[];
}

export interface AcpQuestionEvent {
  sessionId: string;
  agentSessionId: string;
  requestId: string;
  source: "request" | "notification" | string;
  expectsResponse: boolean;
  title?: string;
  prompt: string;
  multiSelect: boolean;
  allowFreeText: boolean;
  options: AcpQuestionOptionDto[];
  questions: AcpQuestionItemDto[];
}

export interface AcpQuestionAnswerDto {
  questionId: string;
  selectedOptionIds?: string[];
  freeText?: string;
}

export interface AcpRespondQuestionRequest {
  sessionId: string;
  requestId: string;
  cancelled?: boolean;
  selectedOptionIds?: string[];
  freeText?: string;
  answers?: AcpQuestionAnswerDto[];
}

export type AcpHistoryEventKind =
  | "user"
  | "assistant"
  | "thought"
  | "tool"
  | "permission"
  | "question"
  | "conclusion";

export interface AcpHistoryEvent {
  seq: number;
  timestampMs: number;
  kind: AcpHistoryEventKind;
  text: string;
  metadata?: Record<string, unknown>;
}

export interface AcpHistorySessionMetadata {
  id: string;
  adapterId: AcpAdapterId;
  adapterLabel: string;
  modelId?: string;
  title: string;
  workspaceId?: string;
  workspaceRoot?: string;
  remoteAgentSessionId?: string;
  supportsLoadSession: boolean;
  createdAtMs: number;
  updatedAtMs: number;
  turnCount: number;
}

export interface AcpHistorySessionRecord {
  schemaVersion: number;
  metadata: AcpHistorySessionMetadata;
  events: AcpHistoryEvent[];
}

export type AcpResumeMode = "resumed" | "read_only_transcript";

export interface AcpSessionResumeRequest {
  historySessionId: string;
  permissionMode?: AcpPermissionMode;
  customExecutable?: string;
  customArgs?: string[];
  injectBuiltinMcp?: boolean;
}

export interface AcpSessionResumeResponse {
  mode: AcpResumeMode;
  newSessionRequired: boolean;
  reason?: string;
  session?: AcpSessionStartResponse;
  history: AcpHistorySessionRecord;
}

export interface AcpExternalMcpConfigResponse {
  serverName: string;
  cliPath: string;
  cliFound: boolean;
  cliSource: string;
  port: number;
  usesPlaceholderPort: boolean;
  hostBridgeRunning?: boolean;
  tokenEnvName: string;
  claudeDesktopJson: string;
  cursorJson: string;
  codexCliToml: string;
  codexCliCommand: string;
  claudeCodeCommand: string;
  geminiCliJson: string;
  notes: string[];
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

export function normalizeDiscoverAdaptersResult(
  raw: AcpDiscoverAdaptersWireResult,
): AcpDiscoverAdaptersResponse {
  if (Array.isArray(raw)) {
    return {
      adapters: raw,
      npmAvailable: true,
      nodeAvailable: true,
    };
  }
  return {
    adapters: Array.isArray(raw?.adapters) ? raw.adapters : [],
    npmAvailable: raw?.npmAvailable !== false,
    nodeAvailable: raw?.nodeAvailable !== false,
  };
}

export async function acpDiscoverAdaptersWithRuntime(
  invoker: AcpInvoker = defaultInvoke,
): Promise<AcpDiscoverAdaptersResponse> {
  const raw = await invoker<AcpDiscoverAdaptersWireResult>("acp_discover_adapters");
  return normalizeDiscoverAdaptersResult(raw);
}

export async function acpDiscoverAdapters(
  invoker: AcpInvoker = defaultInvoke,
): Promise<AcpDiscoveredAdapter[]> {
  const result = await acpDiscoverAdaptersWithRuntime(invoker);
  return result.adapters;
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

export async function acpInstallAdapter(
  request: AcpInstallAdapterRequest,
  invoker: AcpInvoker = defaultInvoke,
): Promise<AcpInstallAdapterResponse> {
  const payload: AcpInstallAdapterRequest = {
    adapterId: request.adapterId,
    ...(request.packageName !== undefined ? { packageName: request.packageName } : {}),
    ...(request.timeoutMs !== undefined ? { timeoutMs: request.timeoutMs } : {}),
  };
  return invoker<AcpInstallAdapterResponse>("acp_install_adapter", { request: payload });
}

export async function acpSessionSetModel(
  request: AcpSessionSetModelRequest,
  invoker: AcpInvoker = defaultInvoke,
): Promise<AcpSessionSetModelResponse> {
  const payload: AcpSessionSetModelRequest = {
    sessionId: request.sessionId,
    modelId: request.modelId,
  };
  return invoker<AcpSessionSetModelResponse>("acp_session_set_model", { request: payload });
}

export async function acpRespondQuestion(
  request: AcpRespondQuestionRequest,
  invoker: AcpInvoker = defaultInvoke,
): Promise<void> {
  const payload: AcpRespondQuestionRequest = {
    sessionId: request.sessionId,
    requestId: request.requestId,
    ...(request.cancelled !== undefined ? { cancelled: request.cancelled } : {}),
    ...(request.selectedOptionIds !== undefined
      ? { selectedOptionIds: [...request.selectedOptionIds] }
      : {}),
    ...(request.freeText !== undefined ? { freeText: request.freeText } : {}),
    ...(request.answers !== undefined
      ? {
          answers: request.answers.map((ans) => ({
            questionId: ans.questionId,
            ...(ans.selectedOptionIds !== undefined
              ? { selectedOptionIds: [...ans.selectedOptionIds] }
              : {}),
            ...(ans.freeText !== undefined ? { freeText: ans.freeText } : {}),
          })),
        }
      : {}),
  };
  await invoker<void>("acp_respond_question", { request: payload });
}

export async function acpHistoryList(
  params?: { workspaceId?: string; limit?: number },
  invoker: AcpInvoker = defaultInvoke,
): Promise<AcpHistorySessionMetadata[]> {
  const args: Record<string, unknown> = {};
  if (params?.workspaceId !== undefined) {
    args.workspaceId = params.workspaceId;
  }
  if (params?.limit !== undefined) {
    args.limit = params.limit;
  }
  return invoker<AcpHistorySessionMetadata[]>(
    "acp_history_list",
    Object.keys(args).length > 0 ? args : undefined,
  );
}

export async function acpHistoryLoad(
  sessionId: string,
  invoker: AcpInvoker = defaultInvoke,
): Promise<AcpHistorySessionRecord> {
  return invoker<AcpHistorySessionRecord>("acp_history_load", { sessionId });
}

export async function acpHistoryDelete(
  sessionId: string,
  invoker: AcpInvoker = defaultInvoke,
): Promise<void> {
  await invoker<void>("acp_history_delete", { sessionId });
}

export async function acpSessionResume(
  request: AcpSessionResumeRequest,
  invoker: AcpInvoker = defaultInvoke,
): Promise<AcpSessionResumeResponse> {
  const payload: AcpSessionResumeRequest = {
    historySessionId: request.historySessionId,
    ...(request.permissionMode !== undefined ? { permissionMode: request.permissionMode } : {}),
    ...(request.customExecutable !== undefined
      ? { customExecutable: request.customExecutable }
      : {}),
    ...(request.customArgs !== undefined ? { customArgs: [...request.customArgs] } : {}),
    ...(request.injectBuiltinMcp !== undefined
      ? { injectBuiltinMcp: request.injectBuiltinMcp }
      : {}),
  };
  return invoker<AcpSessionResumeResponse>("acp_session_resume", { request: payload });
}

export async function acpExternalMcpConfig(
  params?: { port?: number },
  invoker: AcpInvoker = defaultInvoke,
): Promise<AcpExternalMcpConfigResponse> {
  const args = params?.port !== undefined ? { port: params.port } : undefined;
  return invoker<AcpExternalMcpConfigResponse>("acp_external_mcp_config", args);
}

/**
 * Subscribe to `acp:install-progress` events, optionally filtered to a single `adapterId`.
 */
export async function onAcpInstallProgress(
  handler: (event: AcpInstallProgressEvent) => void,
  options?: { adapterId?: AcpAdapterId; listener?: AcpEventListener },
): Promise<AcpUnlistenFn> {
  const listenFn = options?.listener ?? defaultListen;
  const targetAdapterId = options?.adapterId;
  return listenFn<AcpInstallProgressEvent>(ACP_EVENT_INSTALL_PROGRESS, (ev) => {
    if (targetAdapterId && ev.payload.adapterId !== targetAdapterId) {
      return;
    }
    handler(ev.payload);
  });
}

/**
 * Subscribe to `acp:models-changed` events, optionally filtered to a single `sessionId`.
 */
export async function onAcpModelsChanged(
  handler: (event: AcpModelsChangedEvent) => void,
  options?: { sessionId?: string; listener?: AcpEventListener },
): Promise<AcpUnlistenFn> {
  const listenFn = options?.listener ?? defaultListen;
  const targetSessionId = options?.sessionId;
  return listenFn<AcpModelsChangedEvent>(ACP_EVENT_MODELS_CHANGED, (ev) => {
    if (targetSessionId && ev.payload.sessionId !== targetSessionId) {
      return;
    }
    handler(ev.payload);
  });
}

/**
 * Subscribe to `acp:question` events, optionally filtered to a single `sessionId`.
 */
export async function onAcpQuestion(
  handler: (event: AcpQuestionEvent) => void,
  options?: { sessionId?: string; listener?: AcpEventListener },
): Promise<AcpUnlistenFn> {
  const listenFn = options?.listener ?? defaultListen;
  const targetSessionId = options?.sessionId;
  return listenFn<AcpQuestionEvent>(ACP_EVENT_QUESTION, (ev) => {
    if (targetSessionId && ev.payload.sessionId !== targetSessionId) {
      return;
    }
    handler(ev.payload);
  });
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
