/**
 * Agent 桌面桥接类型定义
 * 复用 generated/v3-contracts.ts 中的生成契约，杜绝类型漂移
 */

import type { WireAgentAttachment } from "../../components/desktop/agent/composerAttachments.ts";
import type {
  AgentSessionSummary,
  AgentSendContext,
  AgentStreamPage,
  AgentStreamEvent,
  AgentStreamEventKind,
  AgentRunSummary,
  AgentRunDetail,
  AgentChannelView,
  AgentChannelSave,
  AgentChannelTest,
  AgentReasoningMode,
  AgentPermissionMode,
  AgentPermissionModeView,
  AgentStopAllResult,
  AgentActivityStatus,
  AgentWorkspace,
  AgentSessionExport,
  AgentSessionExportFormat,
  AgentWorkItem,
  AgentQuestionAnswer,
  AgentQuestionItem,
  AgentQuestionStatus,
} from "../../lib/generated/v3-contracts.ts";
import type {
  WorkspaceRecord,
  WorkspaceSummaryView,
  WorkspaceDetailView,
  WorkspaceDataMountView,
  WorkspaceSpatialContext,
  PythonEnvView,
  WorkspaceCreatePayload,
  WorkspaceUpdatePayload,
  WorkspaceMountUpsertPayload,
  WorkspaceSpatialUpdatePayload,
  RunManifestView,
  WorkspaceLineageView,
  LineageVerifyView,
  QuicklookDataUrlView,
  ReproScriptExportView,
  ReproScriptSaveResult,
  LineageBundleExportResult,
  SteerChannel,
  SteerItem,
  PinnedConstraint,
} from "./workspaceComputeTypes.ts";
export type * from "./workspaceComputeTypes.ts";

export type {
  AgentWorkItem,
  AgentWorkspace,
  AgentSessionExport,
  AgentSessionExportFormat,
  AgentSessionSummary,
  AgentSendContext,
  AgentStreamPage,
  AgentStreamEvent,
  AgentStreamEventKind,
  AgentRunSummary,
  AgentRunDetail,
  AgentChannelView,
  AgentChannelSave,
  AgentChannelTest,
  AgentReasoningMode,
  AgentPermissionMode,
  AgentPermissionModeView,
  AgentStopAllResult,
  AgentActivityStatus,
  AgentQuestionAnswer,
  AgentQuestionItem,
  AgentQuestionStatus,
};

export interface AgentChannelDraft {
  id?: string | null;
  protocol: string;
  base_url: string;
  api_key?: string | null;
  model?: string | null;
}

export interface AgentSessionTruncateResult {
  session: AgentSessionSummary;
  cursor: number;
  aoi_restored: boolean;
  workspace_restored?: boolean;
  cancelled_task_ids?: string[];
  reverted_attachments?: WireAgentAttachment[];
}

export interface AgentDisabledItems {
  disabled_providers: string[];
  disabled_models: string[];
  disabled_skills: string[];
}

export type AgentWebSearchProvider =
  | "auto"
  | "tavily"
  | "exa"
  | "serper"
  | "brave"
  | "searxng";

export interface AgentWebSearchApiKeysReady {
  tavily: boolean;
  exa: boolean;
  serper: boolean;
  brave: boolean;
}

export interface AgentWebSearchSettingsView {
  enabled: boolean;
  provider: AgentWebSearchProvider;
  searxng_url: string;
  allow_local_searxng: boolean;
  api_keys_ready: AgentWebSearchApiKeysReady;
}

export interface AgentWebSearchSettingsSave {
  enabled: boolean;
  provider: AgentWebSearchProvider;
  searxng_url: string;
  allow_local_searxng: boolean;
  api_keys?: Record<string, string | null>;
}

export interface AgentWebSearchTestResult {
  ok: boolean;
  provider: string;
  result_count: number;
  latency_ms: number;
  message: string;
}

export interface AgentLiveDeltaPayload {
  session_id: string;
  run_id: string;
  step_index: number;
  kind: "thinking_start" | "thinking" | "thinking_end" | "text" | string;
  delta: string;
  started_at_ms?: number | null;
  duration_ms?: number | null;
}

export interface AgentSessionAttachmentData {
  mime_type: string;
  data_base64: string;
}

export type DesktopAgentBridge = {
  /** Not archived sessions, pinned first; `includeArchived` adds archived ones. `includeEphemeral` is for internal diagnostics only. */
  sessionsList(options?: { includeArchived?: boolean; includeEphemeral?: boolean }): Promise<AgentSessionSummary[]>;
  sessionsCreate(
    title?: string | null,
    workspaceId?: string | null,
    ephemeral?: boolean,
  ): Promise<AgentSessionSummary>;
  /** Promotes an ephemeral session in place; its id, messages and run ids stay. */
  sessionsPromote(sessionId: string): Promise<AgentSessionSummary>;
  sessionsDelete(sessionId: string): Promise<void>;
  sessionsRename(sessionId: string, title: string): Promise<AgentSessionSummary>;
  sessionsSetPinned(sessionId: string, pinned: boolean): Promise<AgentSessionSummary>;
  sessionsSetArchived(sessionId: string, archived: boolean): Promise<AgentSessionSummary>;
  /** `null` moves the session back to the unfiled group. */
  sessionsMove(sessionId: string, workspaceId: string | null): Promise<AgentSessionSummary>;
  /** File content only; the caller asks the user where to save it. */
  sessionsExport(sessionId: string, format: AgentSessionExportFormat): Promise<AgentSessionExport>;
  /** Writes the export into a folder the user just picked (never overwrites); returns the file path. */
  sessionsExportTo(sessionId: string, format: AgentSessionExportFormat, directory: string): Promise<string>;
  workspacesList(): Promise<AgentWorkspace[]>;
  workspacesCreate(name: string, folder?: string | null): Promise<AgentWorkspace>;
  /** `folder: null` unbinds the folder; an absent field is left unchanged. */
  workspacesUpdate(workspaceId: string, change: { name?: string; folder?: string | null }): Promise<AgentWorkspace>;
  /** Sessions in the workspace return to the unfiled group; files are untouched. */
  workspacesDelete(workspaceId: string): Promise<void>;
  send(sessionId: string, text: string, context?: AgentSendContext | null): Promise<string>;
  streamPoll(sessionId: string, cursor: number): Promise<AgentStreamPage>;
  readSessionAttachment?(sessionId: string, attachmentId: string): Promise<AgentSessionAttachmentData>;
  /** Reads a sanitized session-scoped cloud analysis artifact payload for workspace map hydration. */
  readSessionArtifact?(sessionId: string, artifactId: string): Promise<Record<string, unknown>>;
  planApprove(planId: string, snapshot: unknown, outputDir?: string | null): Promise<void>;
  planReject(planId: string): Promise<void>;
  questionAnswer?(
    questionId: string,
    answers: AgentQuestionAnswer[],
    dismissed?: boolean
  ): Promise<{ ok: boolean; question_id: string; run_id?: string; status?: string }>;
  runCancel(runId: string): Promise<boolean>;
  runsList(sessionId: string): Promise<AgentRunSummary[]>;
  runsOpen(runId: string): Promise<AgentRunDetail>;
  /** Runs of a session (newest first) with their request, plans and created download tasks. */
  sessionWork(sessionId: string): Promise<AgentWorkItem[]>;
  /** Truncates session stream before `beforeSeq` (for turn edit/revert) and optionally restores pre-turn workspace state. */
  sessionTruncate?(sessionId: string, beforeSeq: number, restoreWorkspace?: boolean): Promise<AgentSessionTruncateResult>;
  channelsGet(): Promise<AgentChannelView[]>;
  channelsSave(channel: AgentChannelSave): Promise<AgentChannelView[]>;
  channelsTest(channelId: string): Promise<AgentChannelTest>;
  channelsModels(channelId: string): Promise<string[]>;
  channelsTestDraft(draft: AgentChannelDraft): Promise<AgentChannelTest>;
  channelsProbeDraft(draft: AgentChannelDraft): Promise<{ result: AgentChannelTest; models: string[] }>;
  channelsSetDefault(channelId: string): Promise<AgentChannelView[]>;
  channelsDelete(channelId: string): Promise<AgentChannelView[]>;
  channelsRename?(oldId: string, newId: string, apiKey?: string | null): Promise<AgentChannelView[]>;
  disabledItemsGet?(): Promise<AgentDisabledItems>;
  disabledItemsSet?(items: AgentDisabledItems): Promise<AgentDisabledItems>;
  webSearchSettingsGet?(): Promise<AgentWebSearchSettingsView>;
  webSearchSettingsSave?(settings: AgentWebSearchSettingsSave): Promise<AgentWebSearchSettingsView>;
  webSearchTest?(): Promise<AgentWebSearchTestResult>;
  permissionModeGet(sessionId: string | null): Promise<AgentPermissionModeView>;
  permissionModeSetGlobal(mode: AgentPermissionMode): Promise<AgentPermissionModeView>;
  permissionModeSetSession(sessionId: string, mode: AgentPermissionMode | null): Promise<AgentPermissionModeView>;
  stopAll(): Promise<AgentStopAllResult>;
  activityStatus(): Promise<AgentActivityStatus>;
  workspaceV2List?(includeArchived?: boolean): Promise<WorkspaceSummaryView[]>;
  workspaceV2GetDetail?(workspaceId: string): Promise<WorkspaceDetailView>;
  workspaceV2Create?(payload: WorkspaceCreatePayload): Promise<WorkspaceDetailView>;
  workspaceV2Update?(payload: WorkspaceUpdatePayload): Promise<WorkspaceDetailView>;
  workspaceV2Archive?(workspaceId: string, archived?: boolean): Promise<WorkspaceRecord>;
  workspaceV2Delete?(workspaceId: string): Promise<void>;
  workspaceV2SelectActive?(workspaceId: string): Promise<WorkspaceDetailView>;
  workspaceV2MountsList?(workspaceId: string): Promise<WorkspaceDataMountView[]>;
  workspaceV2MountUpsert?(payload: WorkspaceMountUpsertPayload): Promise<WorkspaceDataMountView>;
  workspaceV2MountRemove?(workspaceId: string, aliasOrMountId: string): Promise<boolean>;
  workspaceV2SpatialSave?(workspaceId: string, spatial: WorkspaceSpatialUpdatePayload): Promise<WorkspaceSpatialContext>;
  workspaceV2SpatialUpdate?(workspaceId: string, spatial: WorkspaceSpatialUpdatePayload): Promise<WorkspaceSpatialContext>;
  workspaceV2SyncManifest?(workspaceId: string): Promise<WorkspaceDetailView>;
  workspaceV2ListPythonEnvs?(workspaceId?: string | null): Promise<PythonEnvView[]>;
  workspaceV2PickDirectory?(title?: string | null, defaultPath?: string | null): Promise<string | null>;
  computeReadRunManifest?(workspaceId: string, runId: string): Promise<RunManifestView>;
  computeReadLineageEntries?(workspaceId: string, limit?: number | null): Promise<WorkspaceLineageView>;
  computeReadWorkspaceLineage?(workspaceId: string, limit?: number | null): Promise<WorkspaceLineageView>;
  computeVerifyLineageChain?(workspaceId: string): Promise<LineageVerifyView>;
  computeReadQuicklookDataUrl?(workspaceId: string, pngRelPath: string): Promise<QuicklookDataUrlView>;
  computeExportReproScript?(workspaceId: string, runId: string): Promise<ReproScriptExportView>;
  computeSaveReproScript?(workspaceId: string, runId: string): Promise<ReproScriptSaveResult>;
  computeExportLineageBundle?(
    workspaceId: string,
    runId?: string | null,
    outputDir?: string | null,
  ): Promise<LineageBundleExportResult>;
  runSteer?(sessionId: string, runId: string, channel: SteerChannel, text: string, optimisticId?: string | null): Promise<SteerItem>;
  runSteerEnqueue?(sessionId: string, runId: string, channel: SteerChannel, text: string, optimisticId?: string | null): Promise<SteerItem>;
  runSteerList?(sessionId: string, runId: string, channel?: SteerChannel | null): Promise<SteerItem[]>;
  runSteerWithdraw?(sessionId: string, runId: string, steerId: string): Promise<boolean>;
  runSteerClear?(sessionId: string, runId: string, channel?: SteerChannel | null): Promise<number>;
  sessionPinnedConstraintsList?(sessionId: string): Promise<PinnedConstraint[]>;
  sessionPinnedConstraintsUpsert?(sessionId: string, constraint: PinnedConstraint): Promise<PinnedConstraint[]>;
  sessionPinnedConstraintsRemove?(sessionId: string, constraintId: string): Promise<PinnedConstraint[]>;
};
