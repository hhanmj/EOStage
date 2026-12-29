/**
 * Agent 事件流与真实会话环纯函数逻辑模块
 * 规范：v3-contracts.ts、EOStage Agent UI 规范
 */

import type {
  AgentStreamEvent,
  AgentStreamEventKind,
  AgentMessagePayload,
  AgentMessageRole,
  AgentToolRoundPayload,
  AgentToolRoundStatus,
  AgentPlanCard,
  AgentPlanCardStep,
  AgentConfirmCard,
  AgentCardSnapshot,
  AgentCardRange,
  AgentProgressCard,
  AgentConclusion,
  AgentErrorPayload,
  AgentSendContext,
  AgentRunStatus,
  AgentChannelView,
  AgentStopAllResult,
  AgentCardApproval,
  AgentThinkingStatus,
  AgentQuestionOption,
  AgentQuestionItem,
  AgentQuestionAnswer,
  AgentQuestionStatus,
  AgentWorkspaceSyncAction,
  AgentExportCard,
  AgentMcpUiCard,
} from "../../lib/generated/v3-contracts.ts";
import { t } from "../../i18n/index.ts";
import { normalizeCardApproval } from "./approvalLogic.ts";
import { localMarkersToZh } from "./modelTextMarkers.ts";
import { splitInlineThink } from "./agentThinkSplitLogic.ts";
import { channelHasUsableModel } from "./channelModels.ts";

export interface AgentVerifiedWebSource {
  source_id: string;
  url: string;
  domain: string;
  title: string;
  snippet?: string;
  provider: string;
  fetched?: boolean;
  cited?: boolean;
}

export type StreamToolRoundPayload = AgentToolRoundPayload & {
  web_sources?: AgentVerifiedWebSource[];
  geo_compute_output?: Record<string, unknown>;
};

function parseVerifiedWebSources(raw: unknown): AgentVerifiedWebSource[] | undefined {
  if (!Array.isArray(raw)) return undefined;
  const parsed: AgentVerifiedWebSource[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const rec = item as Record<string, unknown>;
    const source_id = typeof rec.source_id === "string" ? rec.source_id.trim() : "";
    const url = typeof rec.url === "string" ? rec.url.trim() : "";
    if (!source_id || !/^https?:\/\//i.test(url)) continue;
    const domain = typeof rec.domain === "string" && rec.domain.trim() ? rec.domain.trim() : url;
    const title = typeof rec.title === "string" && rec.title.trim() ? rec.title.trim() : domain;
    const snippet = typeof rec.snippet === "string" && rec.snippet.trim() ? rec.snippet.trim() : undefined;
    const provider = typeof rec.provider === "string" && rec.provider.trim() ? rec.provider.trim() : "web";
    parsed.push({
      source_id,
      url,
      domain,
      title,
      ...(snippet ? { snippet } : {}),
      provider,
      fetched: rec.fetched === true,
      cited: rec.cited === true,
    });
  }
  return parsed.length > 0 ? parsed : undefined;
}

export type StreamMessageItem = {
  kind: "message";
  seq: number;
  run_id: string;
  role: AgentMessageRole;
  text: string;
  context: AgentSendContext | null;
  thinking_text?: string | null;
  thinking_ms?: number | null;
};

export type StreamToolGroupItem = {
  kind: "tool_group";
  seq: number;
  run_id: string;
  status: AgentToolRoundStatus;
  rounds: StreamToolRoundPayload[];
};

export type StreamPlanCardItem = {
  kind: "plan_card";
  seq: number;
  run_id: string;
  plan_id: string;
  plan_hash: string;
  max_tier: number;
  steps: AgentPlanCardStep[];
  approval?: AgentCardApproval | null;
  auto_executed?: boolean;
};

export type StreamConfirmCardItem = {
  kind: "confirm_card";
  seq: number;
  run_id: string;
  plan_id: string;
  plan_hash: string;
  snapshot: AgentCardSnapshot;
  approval?: AgentCardApproval | null;
  auto_executed?: boolean;
};

export type StreamProgressCardItem = {
  kind: "progress_card";
  seq: number;
  run_id: string;
  plan_id: string;
  step_index: number | null;
  tool_id: string | null;
  status: string;
  code: string | null;
  created_task_ids?: string[];
};

export type StreamConclusionItem = {
  kind: "conclusion";
  seq: number;
  run_id: string;
  text: string;
  claims: AgentConclusion["claims"];
  reasoning_off_refused: boolean;
  thinking_text?: string | null;
  thinking_ms?: number | null;
  web_sources?: AgentVerifiedWebSource[];
};

export type StreamErrorItem = {
  kind: "error";
  seq: number;
  run_id: string;
  code: string;
  status: string | null;
  plan_id: string | null;
  approval?: AgentCardApproval | null;
  /** 主机自己结束运行时的中文原因（契约 3.33.0 AgentErrorPayload.message_zh）。 */
  message_zh?: string | null;
};

export type StreamStopAllItem = {
  kind: "stop_all";
  seq: number;
  payload: AgentStopAllResult;
};

export type StreamThinkingItem = {
  kind: "thinking";
  seq: number;
  run_id: string;
  step_index: number;
  status: AgentThinkingStatus;
  text: string;
  started_at_ms: number | null;
  thinking_ms: number | null;
};

export type StreamQuestionCardItem = {
  kind: "question_card";
  seq: number;
  run_id: string;
  question_id?: string | null;
  title_zh?: string | null;
  question_zh: string;
  multi_select?: boolean;
  allow_custom?: boolean;
  options: AgentQuestionOption[];
  status?: AgentQuestionStatus | null;
  questions?: AgentQuestionItem[] | null;
  answers?: AgentQuestionAnswer[] | null;
  answer_summary_zh?: string | null;
};

export type StreamWorkspaceSyncItem = {
  kind: "workspace_sync";
  seq: number;
  run_id: string;
  action: AgentWorkspaceSyncAction;
  scene_id: string | null;
  enabled: boolean | null;
  layer_key: string | null;
  target: string | null;
  tab: string | null;
  batch_id: string | null;
  display_name: string | null;
  bbox: [number, number, number, number] | null;
};

export type StreamGeeArtifactItem = {
  kind: "gee_artifact";
  seq: number;
  run_id: string;
  call_id: string;
  tool_id: string;
  tool_args: Record<string, any>;
  summary: Record<string, any>;
  script_preview?: string | null;
};

export type GoalManifestItemStatus =
  | "pending"
  | "ready"
  | "pending_user"
  | "capability_missing";

export type StreamGoalManifestStep = {
  item_id: string;
  label_zh: string;
  status: GoalManifestItemStatus;
  batch_id?: string | null;
  task_id?: string | null;
  note_zh?: string | null;
};

export type StreamGoalManifestItem = {
  kind: "goal_manifest";
  seq: number;
  run_id: string;
  action: string;
  title_zh: string;
  all_ready: boolean;
  ready_count: number;
  items: StreamGoalManifestStep[];
};

export type StreamSteerAppliedItem = {
  kind: "steer_applied";
  seq: number;
  run_id: string;
  steer_id: string;
  channel: "steer" | "aside" | "follow_up";
  text: string;
  optimistic_id?: string | null;
};

export type StreamItem =
  | StreamMessageItem
  | StreamToolGroupItem
  | StreamPlanCardItem
  | StreamConfirmCardItem
  | StreamProgressCardItem
  | StreamConclusionItem
  | StreamErrorItem
  | StreamStopAllItem
  | StreamThinkingItem
  | StreamQuestionCardItem
  | StreamWorkspaceSyncItem
  | StreamGeeArtifactItem
  | StreamGoalManifestItem
  | StreamSteerAppliedItem;

/**
 * 格式化字节大小（1024 进制）
 */
export function formatBytes(bytes: number): string {
  if (isNaN(bytes) || bytes < 0) return "0 B";
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB", "PB"];
  const i = Math.floor(Math.log(bytes) / Math.log(1024));
  const safeI = Math.min(i, units.length - 1);
  const val = bytes / Math.pow(1024, safeI);
  return `${val >= 10 || safeI === 0 ? Math.round(val) : val.toFixed(1)} ${units[safeI]}`;
}

/**
 * D2-1: 分类与归并事件流
 * - message：user 右侧气泡 / assistant 正文
 * - 连续同 run 的 tool_round 归并为一组折叠组（同 call_id 更新最新状态，不同追加；包含 running 组为 running，否则任一 failed 为 failed，全部 done 为 done）
 * - plan_card / confirm_card / progress_card / conclusion / error 各自成卡
 */
/** Append a poll page once by stream sequence, including duplicates within the page. */
export function appendUniqueStreamEvents(
  previous: AgentStreamEvent[],
  incoming: AgentStreamEvent[],
): AgentStreamEvent[] {
  const seen = new Set(previous.map((event) => event.seq));
  const fresh = incoming.filter((event) => {
    if (seen.has(event.seq)) return false;
    seen.add(event.seq);
    return true;
  });
  return fresh.length > 0 ? [...previous, ...fresh] : previous;
}

export interface ClassifyStreamEventsOptions {
  /** 外部已知离开 running 状态的 run_id 集合（如 runs_list 终态或前端已触发停止） */
  settledRunIds?: ReadonlySet<string> | readonly string[];
}

function recomputeToolGroupStatus(group: StreamToolGroupItem) {
  const hasRunning = group.rounds.some((r) => r.status === "running");
  const hasFailed = group.rounds.some((r) => r.status === "failed");
  const hasInterrupted = group.rounds.some((r) => r.status === "interrupted");
  const hasCancelled = group.rounds.some((r) => r.status === "cancelled");
  if (hasRunning) {
    group.status = "running";
  } else if (hasFailed) {
    group.status = "failed";
  } else if (hasInterrupted) {
    group.status = "interrupted";
  } else if (hasCancelled) {
    group.status = "cancelled";
  } else {
    group.status = "done";
  }
}

function clampOpenItemsForRun(
  items: StreamItem[],
  runId: string | null,
  toolTerminalStatus: Exclude<AgentToolRoundStatus, "running">,
  toolSummaryZh: string
) {
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    if (item.kind === "thinking") {
      if (item.status !== "done" && (runId === null || item.run_id === runId)) {
        items[i] = {
          ...item,
          status: "done",
        };
      }
    } else if (item.kind === "tool_group") {
      if (runId !== null && item.run_id !== runId) continue;
      let changed = false;
      const nextRounds = item.rounds.map((round) => {
        if (round.status !== "running") return round;
        changed = true;
        return {
          ...round,
          status: toolTerminalStatus,
          summary_zh: round.summary_zh ?? toolSummaryZh,
        };
      });
      if (changed || item.status === "running") {
        const nextGroup: StreamToolGroupItem = {
          ...item,
          rounds: nextRounds,
        };
        recomputeToolGroupStatus(nextGroup);
        items[i] = nextGroup;
      }
    }
  }
}

export function classifyStreamEvents(
  events: AgentStreamEvent[],
  options?: ClassifyStreamEventsOptions
): StreamItem[] {
  if (!Array.isArray(events)) return [];

  const items: StreamItem[] = [];
  const terminalStatusByRun = new Map<
    string,
    { status: Exclude<AgentToolRoundStatus, "running">; summaryZh: string }
  >();

  for (const event of events) {
    if (!event || typeof event !== "object") continue;
    const kind = event.kind as AgentStreamEventKind | "gee_artifact" | "goal_manifest" | "steer_applied";
    const seq = typeof event.seq === "number" ? event.seq : 0;
    const payload = (event.payload || {}) as Record<string, any>;

    switch (kind) {
      case "message": {
        const role = payload.role === "user" ? "user" : "assistant";
        const rawText = String(payload.text || "");
        const normalizedText = role === "assistant" ? localMarkersToZh(rawText) : rawText;
        const split =
          role === "assistant"
            ? splitInlineThink(normalizedText)
            : { thinkingText: "", answerMarkdown: normalizedText };
        const explicitThinking =
          typeof payload.thinking_text === "string" && payload.thinking_text.trim().length > 0
            ? payload.thinking_text.trim()
            : null;
        const mergedThinking =
          role === "assistant"
            ? explicitThinking || (split.thinkingText ? split.thinkingText : null)
            : null;
        const thinkingMs =
          role === "assistant" &&
          typeof payload.thinking_ms === "number" &&
          Number.isFinite(payload.thinking_ms) &&
          payload.thinking_ms >= 0
            ? payload.thinking_ms
            : null;
        items.push({
          kind: "message",
          seq,
          run_id: String(payload.run_id || ""),
          role,
          text: split.answerMarkdown,
          context: payload.context || null,
          ...(mergedThinking !== null ? { thinking_text: mergedThinking } : {}),
          ...(thinkingMs !== null ? { thinking_ms: thinkingMs } : {}),
        });
        break;
      }

      case "tool_round": {
        const runId = String(payload.run_id || "");
        const callId = String(payload.call_id || "");
        const toolId = String(payload.tool_id || "");
        const status = (payload.status || "running") as AgentToolRoundStatus;

        const started_at =
          typeof payload.started_at === "string" && payload.started_at.trim().length > 0
            ? payload.started_at
            : undefined;
        const duration_ms =
          typeof payload.duration_ms === "number" &&
          Number.isFinite(payload.duration_ms) &&
          payload.duration_ms >= 0
            ? payload.duration_ms
            : undefined;
        const result_count =
          typeof payload.result_count === "number" &&
          Number.isInteger(payload.result_count) &&
          payload.result_count >= 0
            ? payload.result_count
            : undefined;
        const summary_zh =
          typeof payload.summary_zh === "string" && payload.summary_zh.trim().length > 0
            ? payload.summary_zh
            : undefined;
        const target_label =
          typeof payload.target_label === "string" && payload.target_label.trim().length > 0
            ? payload.target_label.trim()
            : undefined;
        const input_summary =
          typeof payload.input_summary === "string" && payload.input_summary.trim().length > 0
            ? payload.input_summary.trim()
            : undefined;
        const output_summary =
          typeof payload.output_summary === "string" && payload.output_summary.trim().length > 0
            ? payload.output_summary.trim()
            : undefined;
        const preview_bbox =
          Array.isArray(payload.preview_bbox) &&
          payload.preview_bbox.length === 4 &&
          payload.preview_bbox.every((v: unknown) => typeof v === "number" && Number.isFinite(v))
            ? (payload.preview_bbox as [number, number, number, number])
            : undefined;
        const preview_admin_code =
          typeof payload.preview_admin_code === "string" &&
          payload.preview_admin_code.trim().length > 0
            ? payload.preview_admin_code.trim()
            : undefined;
        const preview_provider =
          typeof payload.preview_provider === "string" && payload.preview_provider.trim().length > 0
            ? payload.preview_provider.trim()
            : undefined;
        const preview_display_name =
          typeof payload.preview_display_name === "string" &&
          payload.preview_display_name.trim().length > 0
            ? payload.preview_display_name.trim()
            : undefined;
        const candidate = payload.export_card;
        const export_card: AgentExportCard | null =
          candidate &&
          typeof candidate === "object" &&
          typeof (candidate as Record<string, unknown>).path === "string" &&
          typeof (candidate as Record<string, unknown>).filename === "string" &&
          typeof (candidate as Record<string, unknown>).format === "string"
            ? (candidate as AgentExportCard)
            : null;
        const uiCandidate = payload.ui_card;
        const ui_card: AgentMcpUiCard | null =
          uiCandidate &&
          typeof uiCandidate === "object" &&
          !Array.isArray(uiCandidate) &&
          typeof (uiCandidate as Record<string, unknown>).connector_id === "string" &&
          typeof (uiCandidate as Record<string, unknown>).resource_uri === "string" &&
          typeof (uiCandidate as Record<string, unknown>).tool_name === "string"
            ? {
                connector_id: String((uiCandidate as Record<string, unknown>).connector_id),
                resource_uri: String((uiCandidate as Record<string, unknown>).resource_uri),
                tool_name: String((uiCandidate as Record<string, unknown>).tool_name),
                display_mode:
                  (uiCandidate as Record<string, unknown>).display_mode === "aux_pane"
                    ? "aux_pane"
                    : "inline",
              }
            : null;
        const web_sources = parseVerifiedWebSources(payload.web_sources);
        const geo_compute_output =
          payload.geo_compute_output && typeof payload.geo_compute_output === "object"
            ? (payload.geo_compute_output as Record<string, unknown>)
            : undefined;

        const roundPayload: StreamToolRoundPayload = {
          run_id: runId,
          call_id: callId,
          tool_id: toolId,
          status,
          ...(started_at !== undefined ? { started_at } : {}),
          ...(duration_ms !== undefined ? { duration_ms } : {}),
          ...(result_count !== undefined ? { result_count } : {}),
          ...(summary_zh !== undefined ? { summary_zh } : {}),
          ...(target_label !== undefined ? { target_label } : {}),
          ...(input_summary !== undefined ? { input_summary } : {}),
          ...(output_summary !== undefined ? { output_summary } : {}),
          ...(preview_bbox !== undefined ? { preview_bbox } : {}),
          ...(preview_admin_code !== undefined ? { preview_admin_code } : {}),
          ...(preview_provider !== undefined ? { preview_provider } : {}),
          ...(preview_display_name !== undefined ? { preview_display_name } : {}),
          ...(export_card ? { export_card } : {}),
          ...(ui_card ? { ui_card } : {}),
          ...(web_sources ? { web_sources } : {}),
          ...(geo_compute_output ? { geo_compute_output } : {}),
        };

        const recomputeGroupStatus = recomputeToolGroupStatus;

        const existingGroupForCall = callId
          ? items.find(
              (it): it is StreamToolGroupItem =>
                it.kind === "tool_group" &&
                it.run_id === runId &&
                it.rounds.some((r) => r.call_id === callId)
            )
          : undefined;

        let prevFlowIdx = items.length - 1;
        while (
          prevFlowIdx >= 0 &&
          (items[prevFlowIdx].kind === "goal_manifest" ||
            items[prevFlowIdx].kind === "workspace_sync")
        ) {
          prevFlowIdx -= 1;
        }
        const lastItem = prevFlowIdx >= 0 ? items[prevFlowIdx] : undefined;
        if (existingGroupForCall) {
          const existingCallIdx = existingGroupForCall.rounds.findIndex(
            (r) => r.call_id === callId
          );
          if (existingCallIdx >= 0) {
            const prevRound = existingGroupForCall.rounds[existingCallIdx];
            existingGroupForCall.rounds[existingCallIdx] = {
              ...prevRound,
              ...roundPayload,
              ...(roundPayload.target_label === undefined && prevRound.target_label
                ? { target_label: prevRound.target_label }
                : {}),
              ...(roundPayload.input_summary === undefined && prevRound.input_summary
                ? { input_summary: prevRound.input_summary }
                : {}),
              ...(roundPayload.output_summary === undefined && prevRound.output_summary
                ? { output_summary: prevRound.output_summary }
                : {}),
              ...(roundPayload.preview_bbox === undefined && prevRound.preview_bbox
                ? { preview_bbox: prevRound.preview_bbox }
                : {}),
              ...(roundPayload.preview_admin_code === undefined && prevRound.preview_admin_code
                ? { preview_admin_code: prevRound.preview_admin_code }
                : {}),
              ...(roundPayload.preview_provider === undefined && prevRound.preview_provider
                ? { preview_provider: prevRound.preview_provider }
                : {}),
              ...(roundPayload.preview_display_name === undefined && prevRound.preview_display_name
                ? { preview_display_name: prevRound.preview_display_name }
                : {}),
              ...(roundPayload.export_card ? { export_card: roundPayload.export_card } : {}),
              ...(roundPayload.geo_compute_output
                ? { geo_compute_output: roundPayload.geo_compute_output }
                : prevRound.geo_compute_output
                  ? { geo_compute_output: prevRound.geo_compute_output }
                  : {}),
              ...(roundPayload.ui_card
                ? { ui_card: roundPayload.ui_card }
                : prevRound.ui_card
                  ? { ui_card: prevRound.ui_card }
                  : {}),
            };
          }
          recomputeGroupStatus(existingGroupForCall);
        } else if (lastItem && lastItem.kind === "tool_group" && lastItem.run_id === runId) {
          // 同 run 连续 tool_round 归并
          lastItem.rounds.push(roundPayload);
          recomputeGroupStatus(lastItem);
        } else {
          // 开启新工具执行组
          items.push({
            kind: "tool_group",
            seq,
            run_id: runId,
            status,
            rounds: [roundPayload],
          });
        }
        break;
      }

      case "plan_card": {
        const approval =
          payload.approval !== undefined
            ? normalizeCardApproval(payload.approval)
            : undefined;
        const auto_executed = payload.auto_executed === true;
        items.push({
          kind: "plan_card",
          seq,
          run_id: String(payload.run_id || ""),
          plan_id: String(payload.plan_id || ""),
          plan_hash: String(payload.plan_hash || ""),
          max_tier: typeof payload.max_tier === "number" ? payload.max_tier : 0,
          steps: Array.isArray(payload.steps) ? payload.steps : [],
          approval,
          auto_executed,
        });
        break;
      }

      case "confirm_card": {
        const snapshot = (payload.snapshot || {}) as AgentCardSnapshot;
        const approval =
          payload.approval !== undefined
            ? normalizeCardApproval(payload.approval)
            : undefined;
        const auto_executed = payload.auto_executed === true;
        items.push({
          kind: "confirm_card",
          seq,
          run_id: String(payload.run_id || ""),
          plan_id: String(payload.plan_id || ""),
          plan_hash: String(payload.plan_hash || ""),
          snapshot,
          approval,
          auto_executed,
        });
        break;
      }

      case "progress_card": {
        let created_task_ids: string[] | undefined = undefined;
        if (Array.isArray(payload.created_task_ids)) {
          created_task_ids = payload.created_task_ids.filter(
            (id: unknown): id is string => typeof id === "string"
          );
        }
        items.push({
          kind: "progress_card",
          seq,
          run_id: String(payload.run_id || ""),
          plan_id: String(payload.plan_id || ""),
          step_index: typeof payload.step_index === "number" ? payload.step_index : null,
          tool_id: payload.tool_id ? String(payload.tool_id) : null,
          status: String(payload.status || ""),
          code: payload.code ? String(payload.code) : null,
          ...(created_task_ids !== undefined ? { created_task_ids } : {}),
        });
        break;
      }

      case "conclusion": {
        const normalizedConclusion = localMarkersToZh(String(payload.text || ""));
        const splitConclusion = splitInlineThink(normalizedConclusion);
        const explicitThinking =
          typeof payload.thinking_text === "string" && payload.thinking_text.trim().length > 0
            ? payload.thinking_text.trim()
            : null;
        const mergedThinking =
          explicitThinking || (splitConclusion.thinkingText ? splitConclusion.thinkingText : null);
        const thinkingMs =
          typeof payload.thinking_ms === "number" &&
          Number.isFinite(payload.thinking_ms) &&
          payload.thinking_ms >= 0
            ? payload.thinking_ms
            : null;
        const webSources = parseVerifiedWebSources(payload.web_sources);
        const conclusionRunId = String(payload.run_id || "");
        if (conclusionRunId) {
          terminalStatusByRun.set(conclusionRunId, {
            status: "done",
            summaryZh: "工具执行已完成",
          });
          clampOpenItemsForRun(items, conclusionRunId, "done", "工具执行已完成");
        }
        items.push({
          kind: "conclusion",
          seq,
          run_id: conclusionRunId,
          text: splitConclusion.answerMarkdown,
          claims: Array.isArray(payload.claims) ? payload.claims : [],
          reasoning_off_refused: payload.reasoning_off_refused === true,
          ...(mergedThinking !== null ? { thinking_text: mergedThinking } : {}),
          ...(thinkingMs !== null ? { thinking_ms: thinkingMs } : {}),
          ...(webSources ? { web_sources: webSources } : {}),
        });
        break;
      }

      case "thinking": {
        const runId = String(payload.run_id || "");
        const stepIndex =
          typeof payload.step_index === "number" && Number.isInteger(payload.step_index) && payload.step_index >= 0
            ? payload.step_index
            : 0;
        const status: AgentThinkingStatus = payload.status === "done" ? "done" : "thinking";
        const rawThinkingText = typeof payload.text === "string" ? payload.text : "";
        const startedAtMs =
          typeof payload.started_at_ms === "number" && Number.isFinite(payload.started_at_ms) && payload.started_at_ms >= 0
            ? payload.started_at_ms
            : null;
        const thinkingMs =
          typeof payload.thinking_ms === "number" && Number.isFinite(payload.thinking_ms) && payload.thinking_ms >= 0
            ? payload.thinking_ms
            : null;

        const existingIdx = items.findIndex(
          (it): it is StreamThinkingItem =>
            it.kind === "thinking" && it.run_id === runId && it.step_index === stepIndex
        );
        if (existingIdx >= 0) {
          const prev = items[existingIdx] as StreamThinkingItem;
          items[existingIdx] = {
            ...prev,
            status,
            text: rawThinkingText.length > 0 ? rawThinkingText : prev.text,
            started_at_ms: startedAtMs ?? prev.started_at_ms,
            thinking_ms: thinkingMs ?? prev.thinking_ms,
          };
        } else {
          items.push({
            kind: "thinking",
            seq,
            run_id: runId,
            step_index: stepIndex,
            status,
            text: rawThinkingText,
            started_at_ms: startedAtMs,
            thinking_ms: thinkingMs,
          });
        }
        break;
      }

      case "question_card": {
        const normalizeOptions = (raw: unknown): AgentQuestionOption[] =>
          (Array.isArray(raw) ? raw : [])
            .filter((o: unknown): o is Record<string, unknown> => Boolean(o && typeof o === "object"))
            .map((o) => {
              const rawDesc =
                typeof o.description_zh === "string"
                  ? o.description_zh
                  : typeof o.note_zh === "string"
                    ? o.note_zh
                    : typeof o.note === "string"
                      ? o.note
                      : "";
              const trimmedDesc = rawDesc.trim();
              return {
                label_zh: String(o.label_zh || o.value || ""),
                value: String(o.value || o.label_zh || ""),
                ...(typeof o.recommended === "boolean" ? { recommended: o.recommended } : {}),
                ...(trimmedDesc ? { description_zh: trimmedDesc } : {}),
              };
            })
            .filter((o) => o.label_zh.length > 0 || o.value.length > 0);

        const options = normalizeOptions(payload.options);
        const questionId =
          typeof payload.question_id === "string" && payload.question_id.trim().length > 0
            ? payload.question_id.trim()
            : null;
        const titleZh =
          typeof payload.title_zh === "string" && payload.title_zh.trim().length > 0
            ? payload.title_zh.trim()
            : null;
        const multiSelect = Boolean(payload.multi_select);
        const allowCustom =
          typeof payload.allow_custom === "boolean" ? payload.allow_custom : true;
        const status =
          typeof payload.status === "string" &&
          ["waiting", "answered", "dismissed", "superseded", "cancelled"].includes(payload.status)
            ? (payload.status as AgentQuestionStatus)
            : null;
        const questions: AgentQuestionItem[] | null = Array.isArray(payload.questions)
          ? payload.questions
              .filter((q: unknown): q is Record<string, unknown> => Boolean(q && typeof q === "object"))
              .map((q, qIdx) => ({
                id:
                  typeof q.id === "string" && q.id.trim().length > 0
                    ? q.id.trim()
                    : `q${qIdx + 1}`,
                header_zh:
                  typeof q.header_zh === "string" && q.header_zh.trim().length > 0
                    ? q.header_zh.trim()
                    : null,
                question_zh: String(q.question_zh || ""),
                multi_select: Boolean(q.multi_select),
                allow_custom:
                  typeof q.allow_custom === "boolean" ? q.allow_custom : allowCustom,
                options: normalizeOptions(q.options),
              }))
              .filter((q) => q.question_zh.length > 0)
          : null;
        const answers: AgentQuestionAnswer[] | null = Array.isArray(payload.answers)
          ? payload.answers
              .filter((a: unknown): a is Record<string, unknown> => Boolean(a && typeof a === "object"))
              .map((a) => ({
                question_id: String(a.question_id || ""),
                values: Array.isArray(a.values) ? a.values.map((v) => String(v)) : [],
                labels_zh: Array.isArray(a.labels_zh) ? a.labels_zh.map((v) => String(v)) : [],
                custom_text:
                  typeof a.custom_text === "string" && a.custom_text.trim().length > 0
                    ? a.custom_text.trim()
                    : null,
              }))
              .filter((a) => a.question_id.length > 0)
          : null;
        const answerSummaryZh =
          typeof payload.answer_summary_zh === "string" &&
          payload.answer_summary_zh.trim().length > 0
            ? payload.answer_summary_zh.trim()
            : null;

        const nextCard: StreamQuestionCardItem = {
          kind: "question_card",
          seq,
          run_id: String(payload.run_id || ""),
          question_id: questionId,
          title_zh: titleZh,
          question_zh: String(payload.question_zh || ""),
          multi_select: multiSelect,
          allow_custom: allowCustom,
          options,
          status,
          questions,
          answers,
          answer_summary_zh: answerSummaryZh,
        };

        const existingIdx = questionId
          ? items.findIndex(
              (it) => it.kind === "question_card" && it.question_id === questionId
            )
          : -1;
        if (existingIdx >= 0) {
          const prev = items[existingIdx] as StreamQuestionCardItem;
          items[existingIdx] = {
            ...prev,
            ...nextCard,
            title_zh: nextCard.title_zh ?? prev.title_zh,
            question_zh: nextCard.question_zh || prev.question_zh,
            options: nextCard.options.length > 0 ? nextCard.options : prev.options,
            questions:
              nextCard.questions && nextCard.questions.length > 0
                ? nextCard.questions
                : prev.questions,
          };
        } else {
          items.push(nextCard);
        }
        break;
      }

      case "workspace_sync": {
        const rawBbox = payload.bbox;
        let bbox: [number, number, number, number] | null = null;
        if (
          Array.isArray(rawBbox) &&
          rawBbox.length === 4 &&
          rawBbox.every((v: unknown) => typeof v === "number" && Number.isFinite(v))
        ) {
          bbox = [rawBbox[0], rawBbox[1], rawBbox[2], rawBbox[3]];
        }
        items.push({
          kind: "workspace_sync",
          seq,
          run_id: String(payload.run_id || ""),
          action: (payload.action || "aoi_changed") as AgentWorkspaceSyncAction,
          scene_id: typeof payload.scene_id === "string" ? payload.scene_id : null,
          enabled: typeof payload.enabled === "boolean" ? payload.enabled : null,
          layer_key: typeof payload.layer_key === "string" ? payload.layer_key : null,
          target: typeof payload.target === "string" ? payload.target : null,
          tab: typeof payload.tab === "string" ? payload.tab : null,
          batch_id: typeof payload.batch_id === "string" ? payload.batch_id : null,
          display_name: typeof payload.display_name === "string" ? payload.display_name : null,
          bbox,
        });
        break;
      }

      case "error": {
        const approval =
          payload.approval !== undefined
            ? normalizeCardApproval(payload.approval)
            : undefined;
        const errorRunId = String(payload.run_id || "");
        const errorCode = String(payload.code || "");
        const errorStatus = payload.status ? String(payload.status) : null;
        const isCancelled = errorCode === "cancelled" || errorStatus === "cancelled";
        const toolTerminalStatus: Exclude<AgentToolRoundStatus, "running"> = isCancelled
          ? "cancelled"
          : "interrupted";
        const toolSummaryZh = isCancelled ? "工具执行已取消" : "工具执行已中断";
        if (errorRunId) {
          terminalStatusByRun.set(errorRunId, {
            status: toolTerminalStatus,
            summaryZh: toolSummaryZh,
          });
          clampOpenItemsForRun(items, errorRunId, toolTerminalStatus, toolSummaryZh);
        }
        items.push({
          kind: "error",
          seq,
          run_id: errorRunId,
          code: errorCode,
          status: errorStatus,
          plan_id: payload.plan_id ? String(payload.plan_id) : null,
          approval,
          message_zh:
            typeof payload.message_zh === "string" && payload.message_zh.trim()
              ? payload.message_zh
              : null,
        });
        break;
      }

      case "stop_all": {
        const cancelledRuns: string[] = Array.isArray(payload.cancelled_runs)
          ? payload.cancelled_runs
          : [];
        for (const rid of cancelledRuns) {
          if (typeof rid === "string" && rid) {
            terminalStatusByRun.set(rid, {
              status: "cancelled",
              summaryZh: "工具执行已取消",
            });
          }
        }
        clampOpenItemsForRun(items, null, "cancelled", "工具执行已取消");
        items.push({
          kind: "stop_all",
          seq,
          payload: {
            cancelled_runs: cancelledRuns,
            failed_runs: Array.isArray(payload.failed_runs) ? payload.failed_runs : [],
            cancelled_tasks: Array.isArray(payload.cancelled_tasks) ? payload.cancelled_tasks : [],
            failed_tasks: Array.isArray(payload.failed_tasks) ? payload.failed_tasks : [],
          },
        });
        break;
      }

      case "gee_artifact": {
        items.push({
          kind: "gee_artifact",
          seq,
          run_id: String(payload.run_id || ""),
          call_id: String(payload.call_id || ""),
          tool_id: String(payload.tool_id || ""),
          tool_args:
            payload.tool_args && typeof payload.tool_args === "object"
              ? payload.tool_args
              : {},
          summary:
            payload.summary && typeof payload.summary === "object"
              ? payload.summary
              : {},
          script_preview:
            typeof payload.script_preview === "string" ? payload.script_preview : null,
        });
        break;
      }

      case "steer_applied": {
        const steerText = typeof payload.text === "string" ? payload.text.trim() : "";
        const steerId = typeof payload.steer_id === "string" ? payload.steer_id : `steer-${seq}`;
        const rawCh = String(payload.channel || "steer");
        const channel: "steer" | "aside" | "follow_up" =
          rawCh === "aside" || rawCh === "follow_up" ? rawCh : "steer";
        if (steerText) {
          items.push({
            kind: "steer_applied",
            seq,
            run_id: String(payload.run_id || ""),
            steer_id: steerId,
            channel,
            text: steerText,
            optimistic_id:
              typeof payload.optimistic_id === "string" ? payload.optimistic_id : null,
          });
        }
        break;
      }

      case "goal_manifest": {
        const gmRunId = String(payload.run_id || "");
        const gmItems: StreamGoalManifestStep[] = Array.isArray(payload.items)
          ? payload.items
              .filter(
                (it: any): it is Record<string, any> =>
                  Boolean(it) && typeof it === "object" && typeof it.label_zh === "string"
              )
              .map((it: any) => ({
                item_id: String(it.item_id || it.label_zh),
                label_zh: String(it.label_zh),
                status:
                  it.status === "ready" ||
                  it.status === "pending_user" ||
                  it.status === "capability_missing"
                    ? it.status
                    : "pending",
                batch_id: typeof it.batch_id === "string" ? it.batch_id : null,
                task_id: typeof it.task_id === "string" ? it.task_id : null,
                note_zh: typeof it.note_zh === "string" ? it.note_zh : null,
              }))
          : [];
        const nextGoalItem: StreamGoalManifestItem = {
          kind: "goal_manifest",
          seq,
          run_id: gmRunId,
          action: String(payload.action || ""),
          title_zh: String(payload.title_zh || ""),
          all_ready: Boolean(payload.all_ready),
          ready_count: Number(payload.ready_count || 0),
          items: gmItems,
        };
        const existingGoalIdx = gmRunId
          ? items.findIndex((it) => it.kind === "goal_manifest" && it.run_id === gmRunId)
          : -1;
        if (existingGoalIdx >= 0) {
          items[existingGoalIdx] = nextGoalItem;
        } else {
          items.push(nextGoalItem);
        }
        break;
      }

      default: {
        // 未知或保留类型，不抛错，静默忽略
        break;
      }
    }
  }

  // 对所有已终态的 run_id（包括事件流内终态事件与外部 settledRunIds）统一二次收口，
  // 杜绝乱序到达或遗漏封口导致 thinking / tool_round 永久停留在活跃态。
  const settledSet = new Set<string>(terminalStatusByRun.keys());
  if (options?.settledRunIds) {
    for (const rid of options.settledRunIds) {
      if (typeof rid === "string" && rid) settledSet.add(rid);
    }
  }
  for (const rid of settledSet) {
    const term = terminalStatusByRun.get(rid) ?? {
      status: "interrupted" as const,
      summaryZh: "工具执行已结束",
    };
    clampOpenItemsForRun(items, rid, term.status, term.summaryZh);
  }

  return items;
}

export type ExtractedConfirmSnapshot = {
  source: string;
  range: {
    aoi_name: string;
    area_km2: number | null;
    time_range: { start: string | null; end: string | null } | null;
    time_range_zh: string;
    product: string;
  };
  estimated_bytes: number | null;
  estimated_bytes_zh: string;
  output_dir: string;
  raw_snapshot: unknown;
};

/**
 * D3-1: 安全提取确认卡 snapshot 四项
 * 绝不编造任何科学值，缺失/null 显式显示为「未知」，预计大小显式带「估算」
 */
export function confirmSnapshotOf(eventOrPayload: unknown): ExtractedConfirmSnapshot {
  if (!eventOrPayload || typeof eventOrPayload !== "object") {
    return {
      source: t("agent.unknown"),
      range: {
        aoi_name: t("agent.unknown"),
        area_km2: null,
        time_range: null,
        time_range_zh: t("agent.unknown"),
        product: t("agent.unknown"),
      },
      estimated_bytes: null,
      estimated_bytes_zh: t("agent.unknown"),
      output_dir: t("agent.unknown"),
      raw_snapshot: null,
    };
  }

  const p = ("payload" in (eventOrPayload as any)
    ? (eventOrPayload as any).payload
    : eventOrPayload) as Record<string, any> || {};

  const rawSnapshot = ("snapshot" in p ? p.snapshot : p) as Record<string, any> || null;
  const s = rawSnapshot || {};

  const source =
    typeof s.source === "string" && s.source.trim().length > 0 ? s.source.trim() : t("agent.unknown");

  const rangeObj = (s.range || {}) as Record<string, any>;
  const aoiName =
    typeof rangeObj.aoi_name === "string" && rangeObj.aoi_name.trim().length > 0
      ? rangeObj.aoi_name.trim()
      : t("agent.unknown");

  const areaKm2 =
    typeof rangeObj.area_km2 === "number" && !isNaN(rangeObj.area_km2)
      ? rangeObj.area_km2
      : null;

  const timeRangeObj = rangeObj.time_range;
  let timeRange: { start: string | null; end: string | null } | null = null;
  let timeRangeZh = t("agent.unknown");

  if (timeRangeObj && typeof timeRangeObj === "object") {
    const start = timeRangeObj.start ? String(timeRangeObj.start) : null;
    const end = timeRangeObj.end ? String(timeRangeObj.end) : null;
    timeRange = { start, end };
    if (start || end) {
      timeRangeZh = `${start || t("agent.unknown")} ~ ${end || t("agent.unknown")}`;
    }
  }

  const product =
    typeof rangeObj.product === "string" && rangeObj.product.trim().length > 0
      ? rangeObj.product.trim()
      : t("agent.unknown");

  const estimatedBytes =
    typeof s.estimated_bytes === "number" && !isNaN(s.estimated_bytes)
      ? s.estimated_bytes
      : null;

  let estimatedBytesZh = t("agent.unknown");
  if (estimatedBytes !== null) {
    estimatedBytesZh = t("agent.conversation.estimatedBytes", { size: formatBytes(estimatedBytes) });
  }

  const outputDir =
    typeof s.output_dir === "string" && s.output_dir.trim().length > 0
      ? s.output_dir.trim()
      : t("agent.unknown");

  return {
    source,
    range: {
      aoi_name: aoiName,
      area_km2: areaKm2,
      time_range: timeRange,
      time_range_zh: timeRangeZh,
      product,
    },
    estimated_bytes: estimatedBytes,
    estimated_bytes_zh: estimatedBytesZh,
    output_dir: outputDir,
    raw_snapshot: rawSnapshot,
  };
}

/**
 * D-extra-2: 构造 SendContext 载荷；可选模型选择由发送方按最新渠道校验。
 */
export function buildSendContext(
  aoi: { label?: string; name?: string; geometry: unknown } | null,
  timeRange: { start: string | null; end: string | null } | null,
  source: string | null,
  model?: AgentSendContext["model"],
  insarContext?: AgentSendContext["insar_context"],
): AgentSendContext {
  return {
    aoi:
      aoi && aoi.geometry
        ? {
            name: aoi.label || aoi.name || "工作区", // i18n-exempt: model-facing send-context content remains unchanged
            geometry: aoi.geometry,
          }
        : null,
    time_range: timeRange
      ? {
          start: timeRange.start ?? null,
          end: timeRange.end ?? null,
        }
      : null,
    source: source ?? null,
    ...(model ? { model } : {}),
    // WS1: the passive process snapshot travels as its own read-only field;
    // it is never folded into `source` or the user text.
    ...(insarContext ? { insar_context: insarContext } : {}),
  };
}

/**
 * D4-1: Run 运行状态标签转换
 */
export function runStatusLabel(status: AgentRunStatus | string): string {
  switch (status) {
    case "running":
      return t("agent.status.running");
    case "completed":
      return t("agent.status.completed");
    case "failed":
      return t("agent.status.failed");
    case "cancelled":
      return t("agent.status.cancelled");
    case "interrupted":
      return t("agent.status.interrupted");
    default:
      return status ? String(status) : t("agent.unknown");
  }
}

/**
 * D4-1: 取消/中断文案区分（两者绝不混用）
 */
export function errorCancelledWording(status: string | null): string {
  if (status === "interrupted") {
    return t("agent.status.interrupted");
  }
  return t("agent.status.cancelled");
}

export type ChannelReadinessResult = {
  ready: boolean;
  disabled: boolean;
  reason_zh: string;
};

/**
 * D-extra-1: 模型渠道就绪判定
 * - key_ready 自定义渠道，或登录后官方渠道 → 就绪
 * - 未登录官方渠道至少有一个服务端标记的免费模型 → 就绪
 * - 否则禁用 + 一行提示 + 「前往设置 → 模型渠道」
 */
export function channelReadinessFromViews(views: AgentChannelView[]): ChannelReadinessResult {
  if (!Array.isArray(views) || views.length === 0) {
    return {
      ready: false,
      disabled: true,
      reason_zh: t("agent.channels.unconfigured"),
    };
  }

  const canUseChannel = (channel: AgentChannelView): boolean => channelHasUsableModel(channel);
  const defaultChannel = views.find((v) => v.is_default);
  if (defaultChannel && canUseChannel(defaultChannel)) {
    return {
      ready: true,
      disabled: false,
      reason_zh: "",
    };
  }

  if (views.some(canUseChannel)) {
    return {
      ready: true,
      disabled: false,
      reason_zh: "",
    };
  }

  return {
    ready: false,
    disabled: true,
    reason_zh: defaultChannel
      ? t("agent.channels.defaultMissingKey")
      : t("agent.channels.unconfigured"),
  };
}

import type { CompactionStatusEvent } from "./workspaceComputeTypes.ts";

/**
 * Extracts the latest `compaction_status` event emitted by the backend
 * Pinned-Context Compaction engine from a session event stream.
 */
export function extractLatestCompactionStatus(
  events: readonly AgentStreamEvent[],
): CompactionStatusEvent | null {
  for (let i = events.length - 1; i >= 0; i -= 1) {
    const ev = events[i];
    const kind = String((ev as { kind?: unknown }).kind ?? "");
    if (kind !== "compaction_status") continue;
    const payload = (ev.payload ?? {}) as Record<string, unknown>;
    const phase = payload.phase;
    if (phase !== "started" && phase !== "completed" && phase !== "failed") continue;
    return {
      phase,
      before_tokens: Number(payload.before_tokens ?? 0),
      after_tokens: Number(payload.after_tokens ?? 0),
      compacted_turns: Number(payload.compacted_turns ?? 0),
      preserved_aoi: Boolean(payload.preserved_aoi),
      preserved_constraints_count: Number(payload.preserved_constraints_count ?? 0),
      preserved_mounts_count: Number(payload.preserved_mounts_count ?? 0),
      error_code: typeof payload.error_code === "string" ? payload.error_code : null,
    };
  }
  return null;
}

/**
 * Collects all `steer_id` and `optimistic_id` values confirmed by `steer_applied`
 * or `steer_follow_up_ready` stream events so the UI reconciles queued steer pills
 * without duplicate bubbles.
 */
export function extractAppliedSteerIds(
  events: readonly AgentStreamEvent[],
): Set<string> {
  const applied = new Set<string>();
  for (const ev of events) {
    const kind = String((ev as { kind?: unknown }).kind ?? "");
    if (kind !== "steer_applied" && kind !== "steer_follow_up_ready") continue;
    const payload = (ev.payload ?? {}) as Record<string, unknown>;
    if (typeof payload.steer_id === "string" && payload.steer_id) {
      applied.add(payload.steer_id);
    }
    if (typeof payload.optimistic_id === "string" && payload.optimistic_id) {
      applied.add(payload.optimistic_id);
    }
  }
  return applied;
}
