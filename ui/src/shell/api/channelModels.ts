import { t } from "../../i18n/index.ts";
import { applyModelPresetDefaults } from "./modelPresets.ts";
import type {
  AgentChannelModel,
  AgentChannelView,
  AgentModelSelection,
  AgentReasoningLevel,
} from "../../lib/generated/v3-contracts.ts";

export function channelModels(
  channel: Pick<AgentChannelView, "model"> & { models?: AgentChannelModel[] | null },
): AgentChannelModel[] {
  const models = (channel.models ?? []).filter((model) => model.id.trim());
  const defaultId = channel.model.trim();
  if (!defaultId) {
    return models.map((model) => ({ ...model }));
  }
  return models.some((model) => model.id === defaultId)
    ? models.map((model) => ({ ...model }))
    : [{ id: defaultId, input_types: ["text"], reasoning_levels: [] }, ...models.map((model) => ({ ...model }))];
}

export function normalizeChannelModels(
  defaultModelId: string,
  models: readonly AgentChannelModel[],
): AgentChannelModel[] {
  const seen = new Set<string>();
  const normalized = models.flatMap((model) => {
    const id = model.id.trim();
    if (!id || seen.has(id)) return [];
    seen.add(id);
    const name = model.name?.trim();
    const protocol = model.protocol?.trim();
    const reasoningMapping = model.reasoning_param_mapping?.trim();
    const reasoningLevels = (model.reasoning_levels ?? []).flatMap((level) => {
      const name = level.level.trim();
      if (!name) return [];
      return [{ level: name, value: name === "off" ? null : level.value?.trim() || null }];
    });
    const inputTypes = (["text", "image", "video", "pdf"] as const).filter(
      (kind) => kind === "text" || Boolean(model.input_types?.includes(kind)),
    );
    return [{
      id,
      ...(name ? { name } : {}),
      ...(protocol ? { protocol } : {}),
      ...(model.context_window ? { context_window: model.context_window } : {}),
      ...(model.max_output_tokens ? { max_output_tokens: model.max_output_tokens } : {}),
      input_types: inputTypes,
      reasoning_levels: reasoningLevels,
      ...(model.supports_tools !== undefined ? { supports_tools: model.supports_tools } : {}),
      ...(model.supports_structured_output !== undefined
        ? { supports_structured_output: model.supports_structured_output }
        : {}),
      ...(model.supports_web_search !== undefined
        ? { supports_web_search: model.supports_web_search }
        : {}),
      ...(model.supports_mid_turn_system !== undefined
        ? { supports_mid_turn_system: model.supports_mid_turn_system }
        : {}),
      ...(typeof model.is_free === "boolean" ? { is_free: model.is_free } : {}),
      ...(reasoningMapping ? { reasoning_param_mapping: reasoningMapping } : {}),
    }];
  });
  return channelModels({ model: defaultModelId.trim(), models: normalized });
}

export function newChannelModel(id = "", protocol?: string): AgentChannelModel {
  return applyModelPresetDefaults({ id, input_types: ["text"], reasoning_levels: [] }, protocol);
}

export function mergeChannelModels(
  models: readonly AgentChannelModel[],
  ids: readonly string[],
  protocol?: string,
): AgentChannelModel[] {
  const merged = models.map((model) => ({ ...model }));
  for (const id of ids) {
    const trimmed = id.trim();
    if (trimmed && !merged.some((model) => model.id === trimmed)) {
      merged.push(newChannelModel(trimmed, protocol));
    }
  }
  return merged;
}

export function moveChannelModel(
  models: readonly AgentChannelModel[],
  index: number,
  offset: -1 | 1,
): AgentChannelModel[] {
  const target = index + offset;
  if (index < 0 || target < 0 || index >= models.length || target >= models.length) {
    return models.map((model) => ({ ...model }));
  }
  const moved = models.map((model) => ({ ...model }));
  [moved[index], moved[target]] = [moved[target], moved[index]];
  return moved;
}

export function reasoningLevelPresets(protocol: string): AgentReasoningLevel[] {
  return protocol === "anthropic_messages"
    ? [
        { level: "off", value: null },
        { level: "4000", value: "4000" },
        { level: "16000", value: "16000" },
      ]
    : [
        { level: "off", value: null },
        { level: "low", value: "low" },
        { level: "medium", value: "medium" },
        { level: "high", value: "high" },
      ];
}

export const OFFICIAL_CHANNEL_ID = "eostage-official";
const LEGACY_OFFICIAL_CHANNEL_ID = "eostage-plan";

export function isOfficialChannelId(channelId: string | null | undefined): boolean {
  const clean = (channelId ?? "").trim();
  return clean === OFFICIAL_CHANNEL_ID || clean === LEGACY_OFFICIAL_CHANNEL_ID;
}

export function channelDisplayName(channel: Pick<AgentChannelView, "id" | "display_name">): string {
  if (isOfficialChannelId(channel.id)) {
    return t("settings.channels.officialProviderName");
  }
  const custom = channel.display_name?.trim();
  return custom || channel.id;
}

export interface ChannelModelGroup {
  channel: AgentChannelView;
  models: AgentChannelModel[];
}

export function isOfficialGuestFreeModel(
  channel: Pick<AgentChannelView, "id" | "key_ready">,
  model: Pick<AgentChannelModel, "is_free">,
): boolean {
  return isOfficialChannelId(channel.id) && !channel.key_ready && model.is_free === true;
}

export function channelHasUsableModel(
  channel: Pick<AgentChannelView, "id" | "key_ready" | "models">,
): boolean {
  return (
    channel.key_ready ||
    channel.models?.some((model) => isOfficialGuestFreeModel(channel, model)) === true
  );
}

export function groupChannelModels(channels: readonly AgentChannelView[]): ChannelModelGroup[] {
  const rank = (channel: AgentChannelView): number => {
    if (isOfficialChannelId(channel.id)) return 0;
    if (channel.is_default) return 1;
    return 2;
  };
  const sorted = [...channels].sort((a, b) => rank(a) - rank(b));
  return sorted
    // The official catalog is public, but logged-out guests can only use
    // server-marked free models. Custom channels still require a saved key.
    .filter((channel) => channel.key_ready || isOfficialChannelId(channel.id))
    .map((channel) => ({
      channel,
      models: isOfficialChannelId(channel.id) && !channel.key_ready
        ? channelModels(channel).filter((model) => model.is_free === true)
        : channelModels(channel),
    }));
}

export function filterEnabledChannelGroups(
  channels: readonly AgentChannelView[],
  disabledProviders: Readonly<Record<string, boolean>>,
  disabledModelsByChannel: Readonly<Record<string, Readonly<Record<string, boolean>>>>,
): ChannelModelGroup[] {
  return groupChannelModels(channels)
    .filter((group) => !disabledProviders[group.channel.id])
    .map((group) => {
      const disabledMap = disabledModelsByChannel[group.channel.id] ?? {};
      const models = group.models.filter((model) => !disabledMap[model.id]);
      return { channel: group.channel, models };
    })
    .filter((group) => group.models.length > 0);
}

export function resolveModelSelection(
  channels: readonly AgentChannelView[],
  selection: AgentModelSelection | null | undefined,
): AgentModelSelection | null {
  const base = findStrictSelectionBase(channels, selection);
  if (!base) return null;
  const level = selection?.reasoning_level;
  if (level && !base.model.reasoning_levels?.some((item) => item.level === level)) return null;
  return {
    channel_id: base.channel.id,
    model_id: base.model.id,
    ...(level ? { reasoning_level: level } : {}),
  };
}

/** Channel + model exist and are usable, ignoring a stale reasoning level. */
function findStrictSelectionBase(
  channels: readonly AgentChannelView[],
  selection: AgentModelSelection | null | undefined,
): { channel: AgentChannelView; model: AgentChannelModel } | null {
  if (!selection) return null;
  const channel = channels.find((item) => item.id === selection.channel_id);
  if (!channel) return null;
  const officialGuest = isOfficialChannelId(channel.id) && !channel.key_ready;
  if (!channel.key_ready && !officialGuest) return null;
  const model = channelModels(channel).find((item) => item.id === selection.model_id);
  if (!model || (officialGuest && model.is_free !== true)) return null;
  return { channel, model };
}

/**
 * Upgrade a valid guest free selection to a vision-capable free model for
 * image turns, mirroring the Rust guest routing. Display-only: the stored
 * choice stays untouched.
 */
function visionUpgrade(
  channels: readonly AgentChannelView[],
  selection: AgentModelSelection,
): AgentModelSelection | null {
  if (!isOfficialChannelId(selection.channel_id)) return null;
  const channel = channels.find((item) => item.id === selection.channel_id);
  if (!channel || channel.key_ready) return null;
  const current = channelModels(channel).find((item) => item.id === selection.model_id);
  if (!current || current.input_types?.includes("image")) return null;
  const vision = channelModels(channel).find(
    (item) => item.is_free === true && item.input_types?.includes("image"),
  );
  if (!vision) return null;
  return {
    channel_id: channel.id,
    model_id: vision.id,
    ...(current.reasoning_levels?.some((level) => level.level === selection.reasoning_level)
      ? { reasoning_level: selection.reasoning_level }
      : {}),
  };
}

export type ModelSelectionHealth =
  | {
      /** No remembered choice; the guest/backend default applies. */
      status: "none";
      selection: AgentModelSelection | null;
      staleIdentity: null;
    }
  | {
      /** The remembered choice is usable and will be sent. */
      status: "valid";
      selection: AgentModelSelection;
      staleIdentity: null;
    }
  | {
      /**
       * The remembered choice is missing, disabled, logged-out unavailable, or
       * removed: keep its identity for a recovery prompt and never silently
       * substitute another model.
       */
      status: "stale";
      selection: null;
      staleIdentity: AgentModelSelection;
    };

/**
 * One source of truth for "which model will actually be sent": a valid
 * remembered choice is used as-is, no remembered choice falls back to the
 * guest/backend default, and an unusable remembered choice resolves to a
 * stale recovery state instead of a silent coercion.
 */
export function resolveSelectionHealth(
  channels: readonly AgentChannelView[],
  requested: AgentModelSelection | null | undefined,
  options: EffectiveModelSelectionOptions = {},
): ModelSelectionHealth {
  if (!requested) {
    return {
      status: "none",
      selection: resolveEffectiveModelSelection(channels, null, options),
      staleIdentity: null,
    };
  }
  const selection = resolveEffectiveModelSelection(channels, requested, options);
  if (selection) {
    return { status: "valid", selection, staleIdentity: null };
  }
  return { status: "stale", selection: null, staleIdentity: requested };
}

export function buildModelSelection(
  channels: readonly AgentChannelView[],
  channelId: string,
  modelId: string,
  reasoningLevel?: string | null,
): AgentModelSelection | null {
  return resolveModelSelection(channels, {
    channel_id: channelId,
    model_id: modelId,
    reasoning_level: reasoningLevel ?? null,
  });
}

export interface EffectiveModelSelectionOptions {
  /** Guest image turns must use a vision-capable free model when one exists. */
  preferVision?: boolean;
}

/**
 * Resolve the model that will actually be sent. Unlike the strict selector
 * above this coerces stale/paid persisted choices to an available model,
 * mirroring the Rust guest-token allowlist fallback.
 */
export function resolveEffectiveModelSelection(
  channels: readonly AgentChannelView[],
  selection: AgentModelSelection | null | undefined,
  options: EffectiveModelSelectionOptions = {},
): AgentModelSelection | null {
  const groups = groupChannelModels(channels);
  if (!selection) {
    const targetGroup =
      groups.find((group) => group.channel.is_default && channelHasUsableModel(group.channel)) ??
      groups.find((group) => channelHasUsableModel(group.channel)) ?? groups[0];
    if (!targetGroup) return null;
    if (!isOfficialChannelId(targetGroup.channel.id) || targetGroup.channel.key_ready) {
      // Preserve custom/logged-in semantics: no selection remains no
      // selection; the backend default applies.
      return null;
    }
    const freeModels = targetGroup.models.filter((model) => model.is_free === true);
    // Image turns must name a vision-capable free model; Rust fails closed
    // without one, so the picker must not offer a text-only fallback.
    const model = options.preferVision
      ? freeModels.find((candidate) => candidate.input_types?.includes("image"))
      : freeModels[0];
    if (!model) return null;
    return { channel_id: targetGroup.channel.id, model_id: model.id };
  }

  // A remembered choice must validate strictly: an unavailable remembered
  // model resolves to the stale recovery state (null), never to a silent
  // substitution with another channel's model.
  const base = findStrictSelectionBase(channels, selection);
  if (!base) return null;
  const sanitized: AgentModelSelection = {
    channel_id: base.channel.id,
    model_id: base.model.id,
  };
  if (
    selection.reasoning_level &&
    base.model.reasoning_levels?.some((level) => level.level === selection.reasoning_level)
  ) {
    sanitized.reasoning_level = selection.reasoning_level;
  }
  const upgraded = options.preferVision ? visionUpgrade(channels, sanitized) : null;
  if (options.preferVision && !upgraded) {
    // The remembered free model cannot serve this image turn and no
    // vision-capable free model exists: stale, not a silent downgrade.
    if (!base.model.input_types?.includes("image")) return null;
  }
  return upgraded ?? sanitized;
}

export function modelSelectionLabel(
  channels: readonly AgentChannelView[],
  selection: AgentModelSelection | null | undefined,
  options: EffectiveModelSelectionOptions = {},
): string {
  const resolved = resolveEffectiveModelSelection(channels, selection, options);
  if (!resolved) {
    const activeMeta = resolveActiveModelMeta(channels, selection, options);
    return activeMeta.modelLabel || t("shared.channelModels.selectModel");
  }
  const group = groupChannelModels(channels).find((item) => item.channel.id === resolved.channel_id);
  const model = group?.models.find((item) => item.id === resolved.model_id);
  return `${model?.id || resolved.model_id}${resolved.reasoning_level ? ` · ${resolved.reasoning_level}` : ""}`;
}

export function resolveActiveModelMeta(
  channels: readonly AgentChannelView[],
  selection: AgentModelSelection | null | undefined,
  options: EffectiveModelSelectionOptions = {},
): { modelLabel?: string; contextWindow?: number; isFree?: boolean; model?: AgentChannelModel } {
  const groups = groupChannelModels(channels);
  if (groups.length === 0) return {};
  const resolved = resolveEffectiveModelSelection(channels, selection, options);
  const targetGroup = resolved
    ? groups.find((g) => g.channel.id === resolved.channel_id)
    : groups.find((g) => g.channel.is_default && channelHasUsableModel(g.channel)) ??
      groups.find((g) => channelHasUsableModel(g.channel)) ??
      groups.find((g) => g.channel.is_default) ??
      groups[0];
  if (!targetGroup) return {};
  const targetModelId = resolved
    ? resolved.model_id
    : isOfficialChannelId(targetGroup.channel.id) && !targetGroup.channel.key_ready
      ? options.preferVision
        ? targetGroup.models.find((model) => model.is_free === true && model.input_types?.includes("image"))?.id
        : targetGroup.models.find((model) => model.is_free === true)?.id ?? targetGroup.channel.model
      : targetGroup.channel.model;
  if (
    isOfficialChannelId(targetGroup.channel.id) &&
    !targetGroup.channel.key_ready &&
    options.preferVision &&
    !targetModelId
  ) {
    return {};
  }
  const modelObj =
    targetGroup.models.find((m) => m.id === targetModelId) ?? targetGroup.models[0];
  const modelLabel = (modelObj?.id || targetModelId || "").trim() || undefined;
  const rawCtx = modelObj?.context_window;
  const contextWindow =
    typeof rawCtx === "number" && Number.isFinite(rawCtx) && rawCtx > 0 ? rawCtx : undefined;
  return {
    modelLabel,
    contextWindow,
    isFree: isOfficialChannelId(targetGroup.channel.id) && modelObj?.is_free === true,
    model: modelObj,
  };
}

export function parseStoredModelSelection(value: string | null): AgentModelSelection | null {
  if (!value) return null;
  try {
    const parsed = JSON.parse(value) as Partial<AgentModelSelection>;
    if (typeof parsed.channel_id !== "string" || typeof parsed.model_id !== "string") return null;
    return {
      channel_id: parsed.channel_id,
      model_id: parsed.model_id,
      reasoning_level: typeof parsed.reasoning_level === "string" ? parsed.reasoning_level : null,
    };
  } catch {
    return null;
  }
}


/**
 * Adapted from opengeos/GeoLibre (apps/geolibre-desktop/src/lib/assistant/model-discovery.ts, commit dc92b6c)
 * License: MIT, Copyright (c) 2026 Qiusheng Wu
 */
export const KEY_DISCOVERY_SETTLE_MS = 500;

const NON_CHAT_TOOL_MODEL_PATTERN =
  /(?:^|[-_/:.])(audio|realtime|live|transcribe|tts|whisper|dall-e|image|search|embedding|embeddings|babbage|davinci|moderation|instruct|computer-use|deep-research|chat-latest|omni-moderation|text-embedding|veo|imagen|robotics|aqa|rerank)(?:$|[-_/:.\d])/i;

const MODEL_DATE_SNAPSHOT_SUFFIX = /-(20\d{2}-\d{2}-\d{2}|20\d{6})$/;

export function isToolCapableChatModel(id: string): boolean {
  const trimmed = id.trim();
  if (!trimmed) return false;
  return !NON_CHAT_TOOL_MODEL_PATTERN.test(trimmed);
}

export function stripModelDateSnapshot(id: string): string | null {
  const trimmed = id.trim();
  const match = MODEL_DATE_SNAPSHOT_SUFFIX.exec(trimmed);
  if (!match) return null;
  const base = trimmed.slice(0, trimmed.length - match[0].length).trim();
  return base || null;
}

export interface FilterDiscoveredModelsOptions {
  hideNonChat?: boolean;
  collapseSnapshots?: boolean;
}

export function filterDiscoveredModels(
  rawIds: readonly string[],
  options: FilterDiscoveredModelsOptions = {},
): string[] {
  const hideNonChat = options.hideNonChat ?? true;
  const collapseSnapshots = options.collapseSnapshots ?? true;

  const deduped: string[] = [];
  const seen = new Set<string>();
  for (const raw of rawIds) {
    const trimmed = raw.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    if (hideNonChat && !isToolCapableChatModel(trimmed)) continue;
    deduped.push(trimmed);
  }

  if (!collapseSnapshots) {
    return deduped;
  }

  const presentSet = new Set(deduped);
  return deduped.filter((id) => {
    const base = stripModelDateSnapshot(id);
    if (base && presentSet.has(base)) {
      return false;
    }
    return true;
  });
}
