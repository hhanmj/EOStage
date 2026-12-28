/**
 * Pure normalization bridge converting ACP streaming & permission events into
 * EOStage `AgentStreamEvent` shapes so `threadStateLedger`, `AgentConfirmCard`,
 * and `TurnWorkProcessTree` render local ACP sessions with zero parallel cards.
 */

import type {
  AgentStreamEvent,
  AgentToolRoundStatus,
} from "../../lib/generated/v3-contracts.ts";
import type {
  AcpAoiChangedEvent,
  AcpMapLayerLoadEvent,
  AcpPermissionOption,
  AcpPermissionRequestEvent,
  AcpSearchUpdatedEvent,
  AcpSessionUpdateEvent,
  AcpToolCallContent,
} from "../../lib/acpClient.ts";

export const EOSTAGE_MCP_SERVER_NAME = "eostage-rs-mcp" as const;

export interface AcpToolMetaFlags {
  isEostageMcp: boolean;
  displayToolId: string;
}

/**
 * Detects whether an ACP `tool_call` / `tool_call_update` originated from
 * EOStage's injected remote sensing MCP server (`eostage-rs-mcp`).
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
    serverName === EOSTAGE_MCP_SERVER_NAME ||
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
      state.thoughtText += chunk;
      return [
        {
          seq: state.nextSeq(),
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
      state.messageText += chunk;
      return [
        {
          seq: state.nextSeq(),
          kind: "message",
          payload: {
            run_id: state.runId,
            role: "assistant",
            text: state.messageText,
            context: null,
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
      approval: { state: "pending" },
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

export function resolveAcpPermissionOptionId(
  options: readonly AcpPermissionOption[] | undefined,
  intent: "allow" | "reject",
): string | undefined {
  if (!options || options.length === 0) return undefined;
  if (intent === "allow") {
    return (
      options.find((o) => o.kind === "allow_once")?.optionId ??
      options.find((o) => o.kind === "allow_always")?.optionId ??
      options[0]?.optionId
    );
  }
  return (
    options.find((o) => o.kind === "reject_once")?.optionId ??
    options.find((o) => o.kind === "reject_always")?.optionId ??
    options[0]?.optionId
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
  onFocusBounds?: (bounds: { west: number; south: number; east: number; north: number; crs: string }) => void;
  onSearchUpdated?: (ev: AcpSearchUpdatedEvent) => void;
  onMapLayerLoad?: (ev: AcpMapLayerLoadEvent) => void;
}

export function dispatchAcpAoiChanged(
  ev: AcpAoiChangedEvent,
  callbacks: AcpWorkspaceEventCallbacks,
): void {
  callbacks.onOpenMap?.();
  callbacks.onSyncWorkingAoi?.();
  const bounds = extractBboxFromAoiEvent(ev);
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
}
