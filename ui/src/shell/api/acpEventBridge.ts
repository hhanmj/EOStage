/**
 * Pure normalization bridge converting ACP streaming & permission events into
 * EOStage `AgentStreamEvent` shapes so `threadStateLedger`, `AgentConfirmCard`,
 * and `TurnWorkProcessTree` render local ACP sessions with zero parallel cards.
 */

import type {
  AgentStreamEvent,
  AgentToolRoundStatus,
} from "../../lib/generated/v3-contracts.ts";
import {
  EXTERNAL_MCP_HOST_SESSION_ID,
  onAcpMapLayerLoad,
  type AcpAoiChangedEvent,
  type AcpEventListener,
  type AcpHistorySessionRecord,
  type AcpMapLayerLoadEvent,
  type AcpPermissionOption,
  type AcpPermissionRequestEvent,
  type AcpQuestionAnswerDto,
  type AcpQuestionEvent,
  type AcpSearchUpdatedEvent,
  type AcpSessionUpdateEvent,
  type AcpToolCallContent,
  type AcpUnlistenFn,
} from "../../lib/acpClient.ts";

export const EOSTAGE_MCP_SERVER_NAME = "eostage-rs" as const;
export const EOSTAGE_MCP_SERVER_NAME_ALIASES: ReadonlySet<string> = new Set([
  "eostage-rs",
  "eostage-rs-mcp",
]);

export interface AcpToolMetaFlags {
  isEostageMcp: boolean;
  displayToolId: string;
}

/**
 * Detects whether an ACP `tool_call` / `tool_call_update` originated from
 * EOStage's injected remote sensing MCP server (`eostage-rs`, with legacy
 * alias `eostage-rs-mcp`).
 */
export function resolveAcpToolMeta(
  update: AcpSessionUpdateEvent["update"],
): AcpToolMetaFlags {
  const rawTitle = typeof update.title === "string" ? update.title.trim() : "";
  const rawMeta =
    update._meta && typeof update._meta === "object" && !Array.isArray(update._meta)
      ? (update._meta as Record<string, unknown>)
      : null;
  const geminiCliMeta =
    rawMeta && rawMeta["gemini-cli"] && typeof rawMeta["gemini-cli"] === "object"
      ? (rawMeta["gemini-cli"] as Record<string, unknown>)
      : null;
  const mcpMeta =
    geminiCliMeta && geminiCliMeta.mcp && typeof geminiCliMeta.mcp === "object"
      ? (geminiCliMeta.mcp as Record<string, unknown>)
      : null;
  const serverName =
    typeof mcpMeta?.server_name === "string" ? mcpMeta.server_name.trim() : "";
  const mcpToolName =
    typeof mcpMeta?.tool_name === "string" ? mcpMeta.tool_name.trim() : "";

  const candidateName = mcpToolName || rawTitle;
  const isEostageMcp =
    EOSTAGE_MCP_SERVER_NAME_ALIASES.has(serverName) ||
    candidateName.toLowerCase().startsWith("eostage_");

  return {
    isEostageMcp,
    displayToolId: candidateName || "acp_tool_call",
  };
}

function mapAcpToolStatus(status: unknown): AgentToolRoundStatus {
  const s = typeof status === "string" ? status.toLowerCase() : "";
  if (s === "completed" || s === "done" || s === "succeeded") return "done";
  if (s === "failed" || s === "error") return "failed";
  if (s === "cancelled" || s === "canceled") return "cancelled";
  return "running";
}

function extractTextFromUpdateContent(
  content: AcpSessionUpdateEvent["update"]["content"],
): string {
  if (!content) return "";
  if (Array.isArray(content)) {
    const parts: string[] = [];
    for (const item of content as AcpToolCallContent[]) {
      if (item?.type === "content" && typeof item.content?.text === "string") {
        parts.push(item.content.text);
      } else if (item?.type === "diff" && item.path) {
        parts.push(`[diff] ${item.path}`);
      }
    }
    return parts.join("\n");
  }
  if (typeof content === "object" && typeof content.text === "string") {
    return content.text;
  }
  return "";
}

export interface AcpStreamNormalizationState {
  runId: string;
  nextSeq: () => number;
  thoughtText: string;
  messageText: string;
  thoughtStepIndex: number;
  startedAtMs: number;
  /** Monotonic index of the current assistant text segment (incremented when a tool call seals a segment). */
  messageSegmentIndex?: number;
  /** Frozen initial seq of the currently open assistant text segment (null when sealed/not started). */
  activeMessageSegmentSeq?: number | null;
  /** Text accumulated in the currently open assistant text segment. */
  activeSegmentText?: string;
  /** Frozen initial seq of the currently open thought segment. */
  activeThoughtSeq?: number | null;
}

function sealActiveAcpTextAndThoughtSegments(state: AcpStreamNormalizationState): void {
  if (state.activeMessageSegmentSeq != null) {
    state.activeMessageSegmentSeq = null;
    state.activeSegmentText = "";
    state.messageSegmentIndex = (state.messageSegmentIndex ?? 0) + 1;
  }
  if (state.activeThoughtSeq != null || state.thoughtText.length > 0) {
    state.activeThoughtSeq = null;
    state.thoughtText = "";
    state.thoughtStepIndex += 1;
  }
}

/**
 * Normalizes a single `acp:session-update` payload into zero or more EOStage
 * `AgentStreamEvent` items for seamless rendering in `TurnWorkProcessTree`.
 */
export function normalizeAcpSessionUpdate(
  event: AcpSessionUpdateEvent,
  state: AcpStreamNormalizationState,
): AgentStreamEvent[] {
  const u = event.update;
  if (!u || typeof u.sessionUpdate !== "string") {
    return [];
  }

  switch (u.sessionUpdate) {
    case "agent_thought_chunk": {
      const chunk = extractTextFromUpdateContent(u.content);
      if (!chunk) return [];
      if (state.activeThoughtSeq == null) {
        state.activeThoughtSeq = state.nextSeq();
      }
      state.thoughtText += chunk;
      return [
        {
          seq: state.activeThoughtSeq,
          kind: "thinking",
          payload: {
            run_id: state.runId,
            step_index: state.thoughtStepIndex,
            status: "thinking",
            text: state.thoughtText,
            started_at_ms: state.startedAtMs,
            thinking_ms: Math.max(0, Date.now() - state.startedAtMs),
          },
        } as unknown as AgentStreamEvent,
      ];
    }

    case "agent_message_chunk": {
      const chunk = extractTextFromUpdateContent(u.content);
      if (!chunk) return [];
      if (state.messageSegmentIndex == null) {
        state.messageSegmentIndex = 0;
      }
      if (state.activeMessageSegmentSeq == null) {
        state.activeMessageSegmentSeq = state.nextSeq();
        state.activeSegmentText = "";
      }
      state.activeSegmentText = (state.activeSegmentText ?? "") + chunk;
      state.messageText += chunk;
      return [
        {
          seq: state.activeMessageSegmentSeq,
          kind: "message",
          payload: {
            run_id: state.runId,
            role: "assistant",
            text: state.activeSegmentText,
            context: null,
            acp_segment_index: state.messageSegmentIndex,
          },
        } as unknown as AgentStreamEvent,
      ];
    }

    case "plan": {
      const rawEntries = Array.isArray(u.entries) ? u.entries : [];
      const steps = rawEntries.map((entry, idx) => {
        const rec = (entry && typeof entry === "object" ? entry : {}) as Record<string, unknown>;
        return {
          index: idx,
          title_zh: typeof rec.content === "string" ? rec.content : `Step ${idx + 1}`,
          status: typeof rec.status === "string" ? rec.status : "pending",
        };
      });
      if (steps.length === 0) return [];
      return [
        {
          seq: state.nextSeq(),
          kind: "plan_card",
          payload: {
            run_id: state.runId,
            plan_id: `acp-plan-${state.runId}`,
            plan_hash: "acp-plan",
            max_tier: 0,
            steps,
          },
        } as unknown as AgentStreamEvent,
      ];
    }

    case "tool_call":
    case "tool_call_update": {
      sealActiveAcpTextAndThoughtSegments(state);
      const callId =
        typeof u.toolCallId === "string" && u.toolCallId.trim()
          ? u.toolCallId.trim()
          : `acp-tc-${state.runId}`;
      const meta = resolveAcpToolMeta(u);
      const outputSummary = extractTextFromUpdateContent(u.content);
      return [
        {
          seq: state.nextSeq(),
          kind: "tool_round",
          payload: {
            run_id: state.runId,
            call_id: callId,
            tool_id: meta.displayToolId,
            status: mapAcpToolStatus(u.status),
            target_label: meta.isEostageMcp ? "EOStage" : undefined,
            summary_zh: typeof u.title === "string" && u.title.trim() ? u.title.trim() : undefined,
            output_summary: outputSummary || undefined,
          },
        } as unknown as AgentStreamEvent,
      ];
    }

    default:
      return [];
  }
}

/**
 * Converts an `acp:permission-request` (originating from either the external
 * ACP CLI or EOStage's built-in MCP server `Tier::Confirm` gate) into a
 * `confirm_card` `AgentStreamEvent` rendered by the existing `AgentConfirmCard`.
 */
export function normalizeAcpPermissionRequestToConfirmCard(
  event: AcpPermissionRequestEvent,
  runId: string,
  seq: number,
): AgentStreamEvent {
  return {
    seq,
    kind: "confirm_card",
    payload: {
      run_id: runId,
      plan_id: `acp-perm:${event.sessionId}:${event.requestId}`,
      plan_hash: event.inputSha256 || event.requestId,
      snapshot: {
        action: event.toolName || event.title,
        source: event.source === "mcp" ? EOSTAGE_MCP_SERVER_NAME : "acp_local",
        source_display_name_zh:
          event.source === "mcp" ? "EOStage MCP" : "Local ACP Agent",
        acp_permission_request: {
          sessionId: event.sessionId,
          requestId: event.requestId,
          source: event.source,
          title: event.title,
          riskLevel: event.riskLevel,
          summary: event.summary,
          toolName: event.toolName,
          parametersPreview: event.parametersPreview,
          options: event.options,
          inputSha256: event.inputSha256,
          estimatedBytes: event.estimatedBytes,
        },
        ...(typeof event.estimatedBytes === "number"
          ? { estimated_bytes: event.estimatedBytes }
          : {}),
        risk_level: event.riskLevel,
        summary_zh: event.summary,
      },
      approval: { state: "pending", decision: "manual" },
      auto_executed: false,
    },
  } as unknown as AgentStreamEvent;
}

export function isAcpPermissionPlanId(planId: string | null | undefined): boolean {
  return typeof planId === "string" && planId.startsWith("acp-perm:");
}

export function parseAcpPermissionPlanId(
  planId: string | null | undefined,
): { sessionId: string; requestId: string } | null {
  if (!isAcpPermissionPlanId(planId) || !planId) return null;
  const rest = planId.slice("acp-perm:".length);
  const sep = rest.indexOf(":");
  if (sep <= 0 || sep >= rest.length - 1) return null;
  return {
    sessionId: rest.slice(0, sep),
    requestId: rest.slice(sep + 1),
  };
}

/**
 * Builds a terminal `progress_card` event matching `projectConfirmCard` so
 * approving or rejecting an ACP permission card transitions its state cleanly
 * without mutating the original `confirm_card` event.
 */
export function buildAcpPermissionResolutionProgressEvent(
  planId: string,
  runId: string,
  decision: "approved" | "rejected",
  seq: number,
): AgentStreamEvent {
  return {
    seq,
    kind: "progress_card",
    payload: {
      run_id: runId,
      plan_id: planId,
      status: decision,
      code: decision === "approved" ? "plan_approved" : "plan_rejected",
    },
  } as unknown as AgentStreamEvent;
}

/**
 * Merges normalized ACP stream events into the existing event list.
 * Updates `thinking` in place by `(run_id, step_index)` and `message` in place
 * by `(run_id, role="assistant", acp_segment_index)` so post-tool text segments
 * never overwrite pre-tool text segments.
 */
export function mergeAcpStreamEvents(
  prev: readonly AgentStreamEvent[],
  incoming: readonly AgentStreamEvent[],
  state: AcpStreamNormalizationState,
): AgentStreamEvent[] {
  const next = [...prev];
  for (const item of incoming) {
    if (item.kind === "thinking") {
      const incomingStep = (item.payload as Record<string, unknown>)?.step_index;
      const idx = next.findIndex(
        (e) =>
          e.kind === "thinking" &&
          (e.payload as Record<string, unknown>)?.run_id === state.runId &&
          (e.payload as Record<string, unknown>)?.step_index === incomingStep,
      );
      if (idx >= 0) {
        next[idx] = item;
        continue;
      }
    } else if (item.kind === "message") {
      const incomingPayload = item.payload as Record<string, unknown>;
      const incomingSeg = incomingPayload?.acp_segment_index;
      const idx = next.findIndex((e) => {
        if (e.kind !== "message") return false;
        const p = e.payload as Record<string, unknown>;
        if (p?.run_id !== state.runId || p?.role !== "assistant") return false;
        if (incomingSeg !== undefined) {
          return p?.acp_segment_index === incomingSeg;
        }
        return e.seq === item.seq;
      });
      if (idx >= 0) {
        next[idx] = item;
        continue;
      }
    }
    next.push(item);
  }
  return next;
}

/**
 * Finalizes an ACP prompt turn by upgrading the trailing streaming assistant
 * `message` into a terminal `conclusion` (preventing duplicate rendering of
 * the same reply as both `message` and `conclusion`).
 */
export function finalizeAcpTurnEvents(
  prev: readonly AgentStreamEvent[],
  params: {
    runId: string;
    stopReason?: string;
    state: AcpStreamNormalizationState | null;
    fallbackSeq: number;
  },
): AgentStreamEvent[] {
  const { runId, stopReason, state, fallbackSeq } = params;
  const next = [...prev];

  let lastAssistantMsgIdx = -1;
  for (let i = next.length - 1; i >= 0; i -= 1) {
    const ev = next[i];
    if (
      ev.kind === "message" &&
      (ev.payload as Record<string, unknown>)?.run_id === runId &&
      (ev.payload as Record<string, unknown>)?.role === "assistant"
    ) {
      lastAssistantMsgIdx = i;
      break;
    }
  }

  if (lastAssistantMsgIdx >= 0) {
    const targetEv = next[lastAssistantMsgIdx];
    const targetText =
      typeof (targetEv.payload as Record<string, unknown>)?.text === "string"
        ? String((targetEv.payload as Record<string, unknown>).text)
        : state?.activeSegmentText || state?.messageText || "";
    next[lastAssistantMsgIdx] = {
      seq: targetEv.seq,
      kind: "conclusion",
      payload: {
        run_id: runId,
        text: targetText,
        claims: [],
        reasoning_off_refused: false,
        stop_reason: stopReason,
      },
    } as unknown as AgentStreamEvent;
    return next;
  }

  const finalText = state?.activeSegmentText || state?.messageText || "";
  next.push({
    seq: fallbackSeq,
    kind: "conclusion",
    payload: {
      run_id: runId,
      text: finalText,
      claims: [],
      reasoning_off_refused: false,
      stop_reason: stopReason,
    },
  } as unknown as AgentStreamEvent);
  return next;
}

export function resolveAcpPermissionOptionId(
  options: readonly AcpPermissionOption[] | undefined,
  intent: "allow" | "reject",
): string | undefined {
  if (!options || options.length === 0) return undefined;
  if (intent === "allow") {
    return (
      options.find((o) => o.kind === "allow_once")?.optionId ??
      options.find((o) => o.kind === "allow_always")?.optionId
    );
  }
  return (
    options.find((o) => o.kind === "reject_once")?.optionId ??
    options.find((o) => o.kind === "reject_always")?.optionId
  );
}

export function extractBboxFromAoiEvent(
  ev: AcpAoiChangedEvent,
): { west: number; south: number; east: number; north: number; crs: string } | null {
  const raw = ev.working_aoi?.bbox;
  if (!Array.isArray(raw) || raw.length < 4) return null;
  const [west, south, east, north] = raw.map(Number);
  if (![west, south, east, north].every(Number.isFinite)) return null;
  return {
    west,
    south,
    east,
    north,
    crs: ev.working_aoi?.crs || "EPSG:4326",
  };
}

export interface AcpWorkspaceEventCallbacks {
  onOpenMap?: () => void;
  onSyncWorkingAoi?: () => void;
  onUpdateAoi?: (
    bounds: { west: number; south: number; east: number; north: number; crs: string },
    displayName?: string,
    geometry?: Record<string, unknown> | null,
  ) => void;
  onFocusBounds?: (bounds: { west: number; south: number; east: number; north: number; crs: string }) => void;
  onSearchUpdated?: (ev: AcpSearchUpdatedEvent) => void;
  onMapLayerLoad?: (ev: AcpMapLayerLoadEvent) => void;
}

export function dispatchAcpAoiChanged(
  ev: AcpAoiChangedEvent,
  callbacks: AcpWorkspaceEventCallbacks,
): void {
  callbacks.onOpenMap?.();
  const bounds = extractBboxFromAoiEvent(ev);
  if (bounds) {
    callbacks.onUpdateAoi?.(
      bounds,
      ev.working_aoi?.display_name ?? undefined,
      ev.working_aoi?.geometry ?? null,
    );
  }
  callbacks.onSyncWorkingAoi?.();
  if (bounds) {
    callbacks.onFocusBounds?.(bounds);
  }
}

export function dispatchAcpSearchUpdated(
  ev: AcpSearchUpdatedEvent,
  callbacks: AcpWorkspaceEventCallbacks,
): void {
  callbacks.onOpenMap?.();
  callbacks.onSearchUpdated?.(ev);
}

export function dispatchAcpMapLayerLoad(
  ev: AcpMapLayerLoadEvent,
  callbacks: AcpWorkspaceEventCallbacks,
): void {
  callbacks.onOpenMap?.();
  callbacks.onMapLayerLoad?.(ev);
  const rawBbox = ev.layer?.bbox;
  if (ev.layer?.flyTo && Array.isArray(rawBbox) && rawBbox.length >= 4) {
    const [west, south, east, north] = rawBbox.map(Number);
    if ([west, south, east, north].every(Number.isFinite)) {
      callbacks.onFocusBounds?.({ west, south, east, north, crs: "EPSG:4326" });
    }
  }
}

export interface AcpMapLayerVectorFallbackRecord {
  id: string;
  title: string;
  sourceKind: "local_file";
  localSubkind: "local_vector";
  localPath: string | null;
  renderKind: "vector_geojson";
  renderSpec: {
    renderKind: "vector_geojson";
    data: { type: "FeatureCollection"; features: [] };
  };
  bbox: [number, number, number, number] | null;
  visible: true;
  opacity: number;
  provenance: {
    localPath: string;
    toolName: "eostage_load_map_layer";
  };
}

export interface AcpMapLayerLoadMessages {
  rasterPreviewMissing?: string;
  readFailed?: string;
  bridgeUnavailable?: string;
}

export interface AcpMapLayerLoadDeps {
  targetWorkspace: string;
  isActive?: () => boolean;
  hasInspectBridge: () => boolean;
  inspectLocalGisFile: (
    filePath: string,
    options: { renderPreview: boolean },
  ) => Promise<unknown>;
  pushLocalGisResultToMapLayer: (
    inspected: unknown,
    workspace: string,
  ) =>
    | {
        ok: true;
        layer: {
          id: string;
          title: string;
          bbox?: [number, number, number, number] | null;
        };
      }
    | { ok: false; error?: string };
  updateMapLayer: (
    layerId: string,
    patch: { title?: string; opacity?: number },
    workspace: string,
  ) => void;
  registerVectorFallbackLayer: (
    workspace: string,
    layer: AcpMapLayerVectorFallbackRecord,
    options: { autoZoom: boolean; placeOnTop: true },
  ) => void;
  onOpenMap?: () => void;
  onFocusBounds?: (bounds: {
    west: number;
    south: number;
    east: number;
    north: number;
    crs: string;
  }) => void;
  onError?: (message: string) => void;
  formatError?: (err: unknown, fallback: string) => string;
  getMessages?: () => AcpMapLayerLoadMessages;
}

/**
 * Routes an incoming `acp:map-layer-load` event into the target workspace map
 * via `inspectLocalGisFile` -> `pushLocalGisResultToMapLayer` (plus title/opacity
 * patching and vector-only fallback registration), matching the in-app ACP
 * map layer loading pipeline.
 */
export async function executeAcpMapLayerLoad(
  ev: AcpMapLayerLoadEvent,
  deps: AcpMapLayerLoadDeps,
): Promise<void> {
  if (deps.isActive && !deps.isActive()) return;
  let asyncTask: Promise<void> | null = null;

  dispatchAcpMapLayerLoad(ev, {
    onOpenMap: deps.onOpenMap,
    onFocusBounds: deps.onFocusBounds,
    onMapLayerLoad: (payload) => {
      const layer = payload.layer;
      const rawBbox = layer.bbox;
      const validBbox: [number, number, number, number] | undefined =
        Array.isArray(rawBbox) &&
        rawBbox.length >= 4 &&
        rawBbox.slice(0, 4).every((n) => typeof n === "number" && Number.isFinite(n))
          ? [rawBbox[0], rawBbox[1], rawBbox[2], rawBbox[3]]
          : undefined;
      const isVector = layer.layerKind === "vector";
      const msgs = deps.getMessages?.();

      const handleFallbackOrError = (reason?: string) => {
        if (!isVector) {
          deps.onError?.(
            reason?.trim() ||
              msgs?.rasterPreviewMissing ||
              "Failed to render raster preview for map layer",
          );
          return;
        }
        deps.registerVectorFallbackLayer(
          deps.targetWorkspace,
          {
            id: layer.layerId,
            title: layer.title,
            sourceKind: "local_file",
            localSubkind: "local_vector",
            localPath: layer.sourcePath || null,
            renderKind: "vector_geojson",
            renderSpec: {
              renderKind: "vector_geojson",
              data: { type: "FeatureCollection", features: [] },
            },
            bbox: validBbox ?? null,
            visible: true,
            opacity: typeof layer.opacity === "number" ? layer.opacity : 1,
            provenance: {
              localPath: layer.sourcePath,
              toolName: "eostage_load_map_layer",
            },
          },
          { autoZoom: Boolean(layer.flyTo), placeOnTop: true },
        );
      };

      if (layer.sourcePath && deps.hasInspectBridge()) {
        asyncTask = deps
          .inspectLocalGisFile(layer.sourcePath, { renderPreview: true })
          .then((inspected) => {
            if (deps.isActive && !deps.isActive()) return;
            const pushed = deps.pushLocalGisResultToMapLayer(
              inspected,
              deps.targetWorkspace,
            );
            if (pushed.ok) {
              const layerPatch: { title?: string; opacity?: number } = {};
              if (
                layer.title &&
                layer.title.trim() &&
                layer.title.trim() !== pushed.layer.title
              ) {
                layerPatch.title = layer.title.trim();
              }
              if (
                typeof layer.opacity === "number" &&
                Number.isFinite(layer.opacity)
              ) {
                layerPatch.opacity = Math.max(0, Math.min(1, layer.opacity));
              }
              if (Object.keys(layerPatch).length > 0) {
                deps.updateMapLayer(
                  pushed.layer.id,
                  layerPatch,
                  deps.targetWorkspace,
                );
              }
              if (layer.flyTo && !validBbox && pushed.layer.bbox) {
                const [west, south, east, north] = pushed.layer.bbox;
                if ([west, south, east, north].every(Number.isFinite)) {
                  deps.onFocusBounds?.({
                    west,
                    south,
                    east,
                    north,
                    crs: "EPSG:4326",
                  });
                }
              }
            } else {
              handleFallbackOrError(pushed.error);
            }
          })
          .catch((err) => {
            if (deps.isActive && !deps.isActive()) return;
            const fallback = msgs?.readFailed || "Failed to inspect local GIS file";
            const formatted = deps.formatError
              ? deps.formatError(err, fallback)
              : err instanceof Error && err.message.trim()
                ? err.message.trim()
                : fallback;
            handleFallbackOrError(formatted);
          });
      } else {
        handleFallbackOrError(
          msgs?.bridgeUnavailable || "Local GIS bridge is unavailable",
        );
      }
    },
  });

  if (asyncTask) {
    await asyncTask;
  }
}

/**
 * Installs the persistent workspace-level consumer for `acp:map-layer-load`
 * events emitted by the external MCP host (`EXTERNAL_MCP_HOST_SESSION_ID`).
 * Strictly scoped to `EXTERNAL_MCP_HOST_SESSION_ID` so active in-app ACP
 * sessions bound in `DesktopAgentWorkbench` remain isolated with zero duplicate
 * handling.
 */
export async function subscribeExternalMcpMapLayerLoad(
  deps: AcpMapLayerLoadDeps,
  options?: { listener?: AcpEventListener },
): Promise<AcpUnlistenFn> {
  return onAcpMapLayerLoad(
    (ev) => {
      void executeAcpMapLayerLoad(ev, deps);
    },
    {
      sessionId: EXTERNAL_MCP_HOST_SESSION_ID,
      listener: options?.listener,
    },
  );
}

export const ACP_MAX_QUESTION_FREE_TEXT_BYTES = 8 * 1024;

export interface AcpQuestionDraftAnswer {
  selectedOptionIds: string[];
  freeText: string;
}

export type AcpQuestionValidationResult =
  | {
      ok: true;
      selectedOptionIds: string[];
      freeText?: string;
      answers: AcpQuestionAnswerDto[];
    }
  | {
      ok: false;
      code:
        | "empty_answer"
        | "too_many_options"
        | "free_text_disallowed"
        | "free_text_too_long"
        | "unknown_option";
      questionId?: string;
    };

function utf8ByteLength(text: string): number {
  return new TextEncoder().encode(text).length;
}

function validateSingleAcpQuestionDraft(
  options: readonly { id: string }[],
  multiSelect: boolean,
  allowFreeText: boolean,
  draft: AcpQuestionDraftAnswer | undefined,
  questionId?: string,
):
  | { ok: true; selectedOptionIds: string[]; freeText?: string }
  | { ok: false; code: Exclude<AcpQuestionValidationResult, { ok: true }>["code"]; questionId?: string } {
  const selected = Array.from(new Set(draft?.selectedOptionIds ?? []));
  const rawText = draft?.freeText ?? "";
  const trimmedText = rawText.trim();

  if (!multiSelect && selected.length > 1) {
    return { ok: false, code: "too_many_options", questionId };
  }
  const validIds = new Set(options.map((o) => o.id));
  for (const id of selected) {
    if (!validIds.has(id)) {
      return { ok: false, code: "unknown_option", questionId };
    }
  }
  if (utf8ByteLength(rawText) > ACP_MAX_QUESTION_FREE_TEXT_BYTES) {
    return { ok: false, code: "free_text_too_long", questionId };
  }
  if (trimmedText.length > 0 && !allowFreeText) {
    return { ok: false, code: "free_text_disallowed", questionId };
  }
  if (selected.length === 0 && trimmedText.length === 0) {
    return { ok: false, code: "empty_answer", questionId };
  }
  return {
    ok: true,
    selectedOptionIds: selected,
    ...(trimmedText.length > 0 ? { freeText: trimmedText } : {}),
  };
}

/**
 * Validates an `AcpQuestionCard` submission against the exact rules enforced
 * by `validate_question_response` in `src-tauri/src/acp_host.rs`.
 */
export function validateAcpQuestionSubmission(
  event: AcpQuestionEvent,
  drafts: {
    single?: AcpQuestionDraftAnswer;
    byQuestionId?: Readonly<Record<string, AcpQuestionDraftAnswer | undefined>>;
  },
): AcpQuestionValidationResult {
  if (!event.questions || event.questions.length === 0) {
    const res = validateSingleAcpQuestionDraft(
      event.options,
      event.multiSelect,
      event.allowFreeText,
      drafts.single,
    );
    if (!res.ok) return res;
    return {
      ok: true,
      selectedOptionIds: res.selectedOptionIds,
      ...(res.freeText !== undefined ? { freeText: res.freeText } : {}),
      answers: [],
    };
  }

  const answers: AcpQuestionAnswerDto[] = [];
  for (const item of event.questions) {
    const res = validateSingleAcpQuestionDraft(
      item.options,
      item.multiSelect,
      item.allowFreeText,
      drafts.byQuestionId?.[item.id],
      item.id,
    );
    if (!res.ok) return res;
    answers.push({
      questionId: item.id,
      selectedOptionIds: res.selectedOptionIds,
      ...(res.freeText !== undefined ? { freeText: res.freeText } : {}),
    });
  }

  return {
    ok: true,
    selectedOptionIds: [],
    answers,
  };
}

/**
 * Converts a persisted `AcpHistorySessionRecord` into `AgentStreamEvent[]`
 * so resumed or read-only transcripts hydrate seamlessly into the workbench.
 */
export function hydrateAcpHistoryRecordToEvents(
  record: AcpHistorySessionRecord,
): { events: AgentStreamEvent[]; nextSeq: number } {
  const events: AgentStreamEvent[] = [];
  let seq = 1;
  let turnIndex = 0;
  let activeRunId = `acp-hist-${record.metadata.id}-t0`;
  let thoughtStepIndex = 0;

  for (const ev of record.events) {
    const text = typeof ev.text === "string" ? ev.text : "";
    switch (ev.kind) {
      case "user": {
        turnIndex += 1;
        thoughtStepIndex = 0;
        activeRunId = `acp-hist-${record.metadata.id}-t${turnIndex}`;
        events.push({
          seq: seq++,
          kind: "message",
          payload: {
            run_id: activeRunId,
            role: "user",
            text,
            context: null,
          },
        } as unknown as AgentStreamEvent);
        break;
      }
      case "thought": {
        if (!text.trim()) break;
        events.push({
          seq: seq++,
          kind: "thinking",
          payload: {
            run_id: activeRunId,
            step_index: thoughtStepIndex++,
            status: "done",
            text,
            started_at_ms: ev.timestampMs,
            thinking_ms: 0,
          },
        } as unknown as AgentStreamEvent);
        break;
      }
      case "assistant": {
        if (!text) break;
        events.push({
          seq: seq++,
          kind: "message",
          payload: {
            run_id: activeRunId,
            role: "assistant",
            text,
            context: null,
            acp_segment_index: ev.seq,
          },
        } as unknown as AgentStreamEvent);
        break;
      }
      case "tool": {
        const meta = ev.metadata ?? {};
        const callId =
          typeof meta.toolCallId === "string" && meta.toolCallId.trim()
            ? meta.toolCallId.trim()
            : `acp-hist-tc-${ev.seq}`;
        events.push({
          seq: seq++,
          kind: "tool_round",
          payload: {
            run_id: activeRunId,
            call_id: callId,
            tool_id: text || "acp_tool_call",
            status: mapAcpToolStatus(meta.status),
            summary_zh: text || undefined,
          },
        } as unknown as AgentStreamEvent);
        break;
      }
      case "question":
      case "permission": {
        if (!text.trim()) break;
        events.push({
          seq: seq++,
          kind: "message",
          payload: {
            run_id: activeRunId,
            role: "assistant",
            text,
            context: null,
            acp_segment_index: ev.seq,
          },
        } as unknown as AgentStreamEvent);
        break;
      }
      case "conclusion": {
        // Upgrade the trailing assistant message of this run to conclusion when present
        // to avoid duplicate rendering; otherwise omit bare stopReason strings like "end_turn".
        let upgraded = false;
        for (let i = events.length - 1; i >= 0; i -= 1) {
          const prevEv = events[i];
          const p = prevEv.payload as Record<string, unknown>;
          if (p?.run_id !== activeRunId) break;
          if (prevEv.kind === "message" && p?.role === "assistant") {
            events[i] = {
              seq: prevEv.seq,
              kind: "conclusion",
              payload: {
                run_id: activeRunId,
                text: String(p.text ?? ""),
                claims: [],
                reasoning_off_refused: false,
                stop_reason: text || undefined,
              },
            } as unknown as AgentStreamEvent;
            upgraded = true;
            break;
          }
        }
        if (!upgraded && text && text !== "end_turn") {
          events.push({
            seq: seq++,
            kind: "conclusion",
            payload: {
              run_id: activeRunId,
              text,
              claims: [],
              reasoning_off_refused: false,
            },
          } as unknown as AgentStreamEvent);
        }
        break;
      }
      default:
        break;
    }
  }

  return { events, nextSeq: seq };
}

export function describeAcpReadOnlyReasonKey(
  reason: string | null | undefined,
):
  | "agent.acp.readOnlyReasonNoLoad"
  | "agent.acp.readOnlyReasonMissingSession"
  | "agent.acp.readOnlyReasonWorkspaceMissing"
  | "agent.acp.readOnlyReasonAdapterMissing"
  | "agent.acp.readOnlyReasonGeneric" {
  const r = (reason ?? "").trim();
  if (!r || r === "adapter_no_load_session") {
    return "agent.acp.readOnlyReasonNoLoad";
  }
  if (r === "missing_remote_session_id") {
    return "agent.acp.readOnlyReasonMissingSession";
  }
  if (r.startsWith("workspace_unavailable") || r === "missing_workspace_root") {
    return "agent.acp.readOnlyReasonWorkspaceMissing";
  }
  if (r.startsWith("adapter_unavailable")) {
    return "agent.acp.readOnlyReasonAdapterMissing";
  }
  return "agent.acp.readOnlyReasonGeneric";
}
