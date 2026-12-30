/**
 * Pure configuration, discovery cache, and session execution-track memory for
 * local ACP agents (Gemini CLI / Claude Code / Codex CLI / OpenCode / Custom).
 *
 * Security invariants:
 * - Zero shell interpolation: executable paths must be absolute and free of
 *   control characters or shell metacharacters; arguments are always parsed
 *   into a static `string[]`.
 * - Zero secret storage: EOStage never reads or stores third-party CLI tokens
 *   or credentials.
 */

import type {
  AcpAdapterId,
  AcpDiscoveredAdapter,
  AcpHealthStatus,
  AcpProbeAdapterResponse,
} from "./acpClient.ts";

export const ACP_CONFIG_STORAGE_KEY = "eostage.acp.config.v1";
export const ACP_SESSION_TRACK_STORAGE_KEY = "eostage.agent.sessionExecutionTracks.v1";
export const ACP_CONFIG_CHANGED_EVENT = "eostage:acp-config-changed";
export const ACP_CHANNEL_PREFIX = "acp:";
export const ACP_UI_SESSION_PREFIX = "acp-ui-";
export const ACP_UI_READONLY_SESSION_PREFIX = "acp-ui-ro-";

/**
 * Returns true when `sessionId` is a synthetic frontend-only ACP UI session ID
 * (`acp-ui-*`) that must never be sent to native `bridge.agent.*` endpoints.
 */
export function isSyntheticAcpUiSessionId(sessionId: string | null | undefined): boolean {
  return typeof sessionId === "string" && sessionId.startsWith(ACP_UI_SESSION_PREFIX);
}

/**
 * Returns true when `sessionId` represents a persisted read-only ACP history
 * transcript (`acp-ui-ro-<historyId>`).
 */
export function isAcpReadOnlyUiSessionId(sessionId: string | null | undefined): boolean {
  return (
    typeof sessionId === "string" &&
    sessionId.startsWith(ACP_UI_READONLY_SESSION_PREFIX) &&
    sessionId.length > ACP_UI_READONLY_SESSION_PREFIX.length
  );
}

/**
 * Extracts the persisted `<historyId>` from a read-only UI session ID
 * (`acp-ui-ro-<historyId>`), or returns `null` when not a read-only ID.
 */
export function extractAcpHistoryIdFromReadOnlyUiId(
  sessionId: string | null | undefined,
): string | null {
  if (!isAcpReadOnlyUiSessionId(sessionId) || !sessionId) return null;
  return sessionId.slice(ACP_UI_READONLY_SESSION_PREFIX.length);
}

export interface AcpReadOnlyNoticeCacheEntry {
  reason?: string;
  adapterId: AcpAdapterId;
  adapterLabel: string;
}

const acpReadOnlyNoticeCache = new Map<string, AcpReadOnlyNoticeCacheEntry>();

export function rememberAcpReadOnlyNotice(
  readonlyUiId: string,
  entry: AcpReadOnlyNoticeCacheEntry,
): void {
  if (!isAcpReadOnlyUiSessionId(readonlyUiId)) return;
  acpReadOnlyNoticeCache.set(readonlyUiId, {
    ...(entry.reason !== undefined ? { reason: entry.reason } : {}),
    adapterId: entry.adapterId,
    adapterLabel: entry.adapterLabel,
  });
}

export function getAcpReadOnlyNotice(
  readonlyUiId: string | null | undefined,
): AcpReadOnlyNoticeCacheEntry | null {
  if (!readonlyUiId) return null;
  return acpReadOnlyNoticeCache.get(readonlyUiId) ?? null;
}

export function clearAcpReadOnlyNotice(readonlyUiId: string | null | undefined): void {
  if (!readonlyUiId) return;
  acpReadOnlyNoticeCache.delete(readonlyUiId);
}

export function clearAllAcpReadOnlyNotices(): void {
  acpReadOnlyNoticeCache.clear();
}

export type BuiltinAcpAdapterId = Exclude<AcpAdapterId, "custom">;

export interface AcpAdapterPreset {
  readonly id: BuiltinAcpAdapterId;
  readonly displayName: string;
  readonly installCommand: string;
  readonly docsUrl: string;
}

export const ACP_ADAPTER_PRESETS: readonly AcpAdapterPreset[] = [
  {
    id: "gemini_cli",
    displayName: "Gemini CLI",
    installCommand: "npm i -g @google/gemini-cli",
    docsUrl: "https://github.com/google-gemini/gemini-cli",
  },
  {
    id: "claude_code",
    displayName: "Claude Code",
    installCommand: "npm i -g @agentclientprotocol/claude-agent-acp",
    docsUrl: "https://agentclientprotocol.com",
  },
  {
    id: "codex_cli",
    displayName: "Codex CLI",
    installCommand: "npm i -g @agentclientprotocol/codex-acp",
    docsUrl: "https://agentclientprotocol.com",
  },
  {
    id: "open_code",
    displayName: "OpenCode",
    installCommand: "npm i -g opencode-ai",
    docsUrl: "https://opencode.ai",
  },
] as const;

export interface AcpAdapterConfigEntry {
  enabled: boolean;
  executableOverride?: string;
  argsOverride?: string[];
}

export interface AcpCustomAdapterEntry {
  id: string;
  displayName: string;
  executable: string;
  args: string[];
  enabled: boolean;
}

export interface AcpSettingsConfig {
  adapters: Partial<Record<BuiltinAcpAdapterId, AcpAdapterConfigEntry>>;
  customAdapters: AcpCustomAdapterEntry[];
}

export type AgentExecutionTrack = "native_harness" | "acp_local";

export interface SessionExecutionTrackMeta {
  execution_track: AgentExecutionTrack;
  acp_adapter_id?: AcpAdapterId;
  acp_custom_id?: string;
  acp_display_name?: string;
}

export interface AcpPickerAdapterItem {
  channelId: string;
  adapterId: AcpAdapterId;
  customId?: string;
  displayName: string;
  status: AcpHealthStatus;
  protocolVersion?: number;
  /** Resolved executable path for display (discovered/probed or overridden). */
  resolvedExecutable?: string;
  /** Explicit user-configured executable override (or custom adapter executable). */
  customExecutableOverride?: string;
  /** Explicit user-configured args override (or custom adapter args). */
  customArgsOverride?: string[];
  /** Display executable path (alias of resolvedExecutable for backward compatibility). */
  executable?: string;
  /** Display args list (for UI preview only, not automatically sent as customArgs). */
  args?: string[];
  enabled: boolean;
}

const DEFAULT_CONFIG: AcpSettingsConfig = {
  adapters: {},
  customAdapters: [],
};

const configListeners = new Set<() => void>();
const cachedProbeResults: Record<string, AcpProbeAdapterResponse> = {};

/**
 * Records a handshake probe result in the shared session cache and notifies
 * subscribers (`AgentModelPicker`, `DesktopAgentWorkbench`) so probed statuses
 * propagate immediately outside `LocalAcpAgentsSection`.
 */
export function recordAcpProbeResult(
  key: string,
  response: AcpProbeAdapterResponse,
): void {
  cachedProbeResults[key] = response;
  notifyAcpConfigChanged();
}

export function getCachedAcpProbeResults(): Readonly<Record<string, AcpProbeAdapterResponse | undefined>> {
  return cachedProbeResults;
}

export function clearCachedAcpProbeResults(): void {
  for (const key of Object.keys(cachedProbeResults)) {
    delete cachedProbeResults[key];
  }
}

/**
 * Removes a single cached handshake probe result (e.g. after 1-click adapter
 * install or executable override save) so stale failures never mask a newly
 * installed or updated adapter in `AgentModelPicker` or Settings.
 */
export function clearCachedAcpProbeResult(key: string): void {
  delete cachedProbeResults[key];
}

export function subscribeAcpConfigChanged(listener: () => void): () => void {
  configListeners.add(listener);
  return () => {
    configListeners.delete(listener);
  };
}

export function notifyAcpConfigChanged(): void {
  for (const listener of [...configListeners]) {
    listener();
  }
  try {
    if (typeof window !== "undefined") {
      window.dispatchEvent(new window.CustomEvent(ACP_CONFIG_CHANGED_EVENT));
    }
  } catch {
    /* Optional browser event */
  }
}

export function loadAcpSettingsConfig(): AcpSettingsConfig {
  if (typeof window === "undefined") {
    return { adapters: {}, customAdapters: [] };
  }
  try {
    const raw = window.localStorage.getItem(ACP_CONFIG_STORAGE_KEY);
    if (!raw) return { adapters: {}, customAdapters: [] };
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return { adapters: {}, customAdapters: [] };
    }
    const rec = parsed as Record<string, unknown>;
    const adapters: Partial<Record<BuiltinAcpAdapterId, AcpAdapterConfigEntry>> = {};
    if (rec.adapters && typeof rec.adapters === "object" && !Array.isArray(rec.adapters)) {
      for (const preset of ACP_ADAPTER_PRESETS) {
        const entry = (rec.adapters as Record<string, unknown>)[preset.id];
        if (!entry || typeof entry !== "object" || Array.isArray(entry)) continue;
        const e = entry as Record<string, unknown>;
        adapters[preset.id] = {
          enabled: typeof e.enabled === "boolean" ? e.enabled : true,
          ...(typeof e.executableOverride === "string" && e.executableOverride.trim()
            ? { executableOverride: e.executableOverride.trim() }
            : {}),
          ...(Array.isArray(e.argsOverride)
            ? { argsOverride: e.argsOverride.filter((a): a is string => typeof a === "string") }
            : {}),
        };
      }
    }
    const customAdapters: AcpCustomAdapterEntry[] = [];
    if (Array.isArray(rec.customAdapters)) {
      for (const item of rec.customAdapters) {
        if (!item || typeof item !== "object" || Array.isArray(item)) continue;
        const c = item as Record<string, unknown>;
        const id = typeof c.id === "string" ? c.id.trim() : "";
        const displayName = typeof c.displayName === "string" ? c.displayName.trim() : "";
        const executable = typeof c.executable === "string" ? c.executable.trim() : "";
        if (!id || !displayName || !executable) continue;
        customAdapters.push({
          id,
          displayName,
          executable,
          args: Array.isArray(c.args)
            ? c.args.filter((a): a is string => typeof a === "string")
            : [],
          enabled: typeof c.enabled === "boolean" ? c.enabled : true,
        });
      }
    }
    return { adapters, customAdapters };
  } catch {
    return { ...DEFAULT_CONFIG, adapters: {}, customAdapters: [] };
  }
}

export function saveAcpSettingsConfig(next: AcpSettingsConfig): void {
  if (typeof window !== "undefined") {
    try {
      window.localStorage.setItem(ACP_CONFIG_STORAGE_KEY, JSON.stringify(next));
    } catch {
      /* Storage is optional */
    }
  }
  notifyAcpConfigChanged();
}

export function getAcpAdapterPreset(id: AcpAdapterId): AcpAdapterPreset | undefined {
  return ACP_ADAPTER_PRESETS.find((preset) => preset.id === id);
}

export function isAcpAdapterEnabled(
  config: AcpSettingsConfig,
  id: BuiltinAcpAdapterId,
): boolean {
  const entry = config.adapters[id];
  return entry ? entry.enabled !== false : true;
}

export function acpAdapterDisplayName(
  adapterId: AcpAdapterId,
  customAdapters?: readonly AcpCustomAdapterEntry[],
  customId?: string,
): string {
  if (adapterId === "custom" && customId && customAdapters) {
    const found = customAdapters.find((item) => item.id === customId);
    if (found?.displayName) return found.displayName;
  }
  const preset = getAcpAdapterPreset(adapterId);
  return preset ? preset.displayName : "Custom ACP";
}

/**
 * Validates a user-provided ACP executable path (mirrors Rust host guards
 * without touching the filesystem). Rejects relative paths, `..` traversal
 * segments, control chars, shell operators, and empty strings.
 */
export function validateCustomAcpExecutable(
  rawPath: string,
):
  | { ok: true; normalized: string }
  | { ok: false; code: "empty" | "not_absolute" | "unsafe_chars" | "invalidTraversal" } {
  const trimmed = rawPath.trim();
  if (!trimmed) {
    return { ok: false, code: "empty" };
  }
  if (/[\0\r\n;|&`$<>]/.test(trimmed)) {
    return { ok: false, code: "unsafe_chars" };
  }
  const isPosixAbs = trimmed.startsWith("/");
  const isWindowsAbs = /^[A-Za-z]:[\\/]/.test(trimmed);
  if (!isPosixAbs && !isWindowsAbs) {
    return { ok: false, code: "not_absolute" };
  }
  const segments = trimmed.split(/[\\/]+/);
  if (segments.some((seg) => seg === "..")) {
    return { ok: false, code: "invalidTraversal" };
  }
  return { ok: true, normalized: trimmed };
}

/**
 * Splits a static CLI argument string into an explicit `string[]` without
 * invoking any shell. Supports single and double quotes.
 */
export function parseStaticArgsInput(
  raw: string,
): { ok: true; args: string[] } | { ok: false; code: "unclosed_quote" | "control_char" } {
  if (/[\0\r\n]/.test(raw)) {
    return { ok: false, code: "control_char" };
  }
  const args: string[] = [];
  let current = "";
  let inToken = false;
  let quote: "'" | '"' | null = null;

  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i];
    if (quote) {
      if (ch === quote) {
        quote = null;
      } else if (
        ch === "\\" &&
        quote === '"' &&
        i + 1 < raw.length &&
        (raw[i + 1] === '"' || raw[i + 1] === "\\")
      ) {
        i += 1;
        current += raw[i];
      } else {
        current += ch;
      }
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      inToken = true;
      continue;
    }
    if (/\s/.test(ch)) {
      if (inToken) {
        args.push(current);
        current = "";
        inToken = false;
      }
      continue;
    }
    current += ch;
    inToken = true;
  }

  if (quote !== null) {
    return { ok: false, code: "unclosed_quote" };
  }
  if (inToken) {
    args.push(current);
  }
  return { ok: true, args };
}

export function buildAcpChannelId(adapterId: AcpAdapterId, customId?: string): string {
  if (adapterId === "custom" && customId?.trim()) {
    return `${ACP_CHANNEL_PREFIX}custom:${customId.trim()}`;
  }
  return `${ACP_CHANNEL_PREFIX}${adapterId}`;
}

export function isAcpChannelId(channelId: string | null | undefined): boolean {
  return typeof channelId === "string" && channelId.startsWith(ACP_CHANNEL_PREFIX);
}

export function parseAcpChannelId(
  channelId: string | null | undefined,
): { adapterId: AcpAdapterId; customId?: string } | null {
  if (!isAcpChannelId(channelId) || !channelId) return null;
  const rest = channelId.slice(ACP_CHANNEL_PREFIX.length);
  if (rest.startsWith("custom:")) {
    const customId = rest.slice("custom:".length).trim();
    return customId ? { adapterId: "custom", customId } : { adapterId: "custom" };
  }
  if (
    rest === "gemini_cli" ||
    rest === "claude_code" ||
    rest === "codex_cli" ||
    rest === "open_code" ||
    rest === "custom"
  ) {
    return { adapterId: rest };
  }
  return null;
}

export function buildAcpPickerAdapters(
  discovered: readonly AcpDiscoveredAdapter[],
  config: AcpSettingsConfig,
  probeByKey?: Readonly<Record<string, AcpProbeAdapterResponse | undefined>>,
): AcpPickerAdapterItem[] {
  const effectiveProbes = probeByKey ?? cachedProbeResults;
  const items: AcpPickerAdapterItem[] = [];
  const discoveredById = new Map<AcpAdapterId, AcpDiscoveredAdapter>();
  for (const d of discovered) {
    discoveredById.set(d.adapterId, d);
  }

  for (const preset of ACP_ADAPTER_PRESETS) {
    const entry = config.adapters[preset.id];
    const enabled = entry ? entry.enabled !== false : true;
    const found = discoveredById.get(preset.id);
    const probe = effectiveProbes[preset.id];
    const hasOverride = Boolean(entry?.executableOverride?.trim());
    const status: AcpHealthStatus = probe?.status ?? found?.status ?? (hasOverride ? "auth_required" : "not_installed");
    if (!enabled) continue;
    // Include adapters that are discovered, ready, auth_required, missing_adapter, or overridden.
    if (status === "not_installed" && !hasOverride) continue;
    const resolvedExecutable =
      entry?.executableOverride?.trim() || probe?.resolvedExecutable || found?.executable;
    const customExecutableOverride = entry?.executableOverride?.trim() || undefined;
    const customArgsOverride = entry?.argsOverride?.length ? entry.argsOverride : undefined;
    items.push({
      channelId: buildAcpChannelId(preset.id),
      adapterId: preset.id,
      displayName: found?.displayName || preset.displayName,
      status,
      ...(typeof probe?.protocolVersion === "number" ? { protocolVersion: probe.protocolVersion } : {}),
      ...(resolvedExecutable ? { resolvedExecutable, executable: resolvedExecutable } : {}),
      ...(customExecutableOverride ? { customExecutableOverride } : {}),
      ...(customArgsOverride ? { customArgsOverride } : {}),
      args: customArgsOverride ?? probe?.resolvedArgs ?? found?.args ?? [],
      enabled: true,
    });
  }

  for (const custom of config.customAdapters) {
    if (!custom.enabled) continue;
    const probe = effectiveProbes[`custom:${custom.id}`];
    items.push({
      channelId: buildAcpChannelId("custom", custom.id),
      adapterId: "custom",
      customId: custom.id,
      displayName: custom.displayName,
      status: probe?.status ?? "auth_required",
      ...(typeof probe?.protocolVersion === "number" ? { protocolVersion: probe.protocolVersion } : {}),
      resolvedExecutable: custom.executable,
      customExecutableOverride: custom.executable,
      ...(custom.args.length > 0 ? { customArgsOverride: custom.args } : {}),
      executable: custom.executable,
      args: custom.args,
      enabled: true,
    });
  }

  return items;
}

/**
 * Builds optional `customExecutable` / `customArgs` fields for `acpSessionStart`.
 * Built-in adapters without explicit user overrides return `{}` so the Rust host
 * can reuse its cached `probed_launches` resolution.
 */
export function buildAcpSessionStartLaunchOverrides(
  adapter: AcpPickerAdapterItem,
): { customExecutable?: string; customArgs?: string[] } {
  if (adapter.adapterId === "custom") {
    const exe = (adapter.customExecutableOverride || adapter.resolvedExecutable || adapter.executable || "").trim();
    const args = adapter.customArgsOverride ?? adapter.args;
    return {
      ...(exe ? { customExecutable: exe } : {}),
      ...(args && args.length > 0 ? { customArgs: args } : {}),
    };
  }
  const overrideExe = adapter.customExecutableOverride?.trim();
  const overrideArgs = adapter.customArgsOverride;
  return {
    ...(overrideExe ? { customExecutable: overrideExe } : {}),
    ...(overrideArgs && overrideArgs.length > 0 ? { customArgs: overrideArgs } : {}),
  };
}

export interface TrackSwitchEvaluation {
  shouldShowNotice: boolean;
  requiresNewSession: boolean;
  direction: "to_acp" | "to_native" | "switch_acp" | null;
  targetName: string;
}

/**
 * Pure policy for honest session isolation when switching between EOStage's
 * native harness and a local ACP agent (or between two different ACP agents).
 */
export function resolveTrackSwitchNotice(input: {
  activeTrack: AgentExecutionTrack;
  activeAdapterKey?: string | null;
  targetTrack: AgentExecutionTrack;
  targetAdapterKey?: string | null;
  targetDisplayName: string;
  hasExistingMessages: boolean;
}): TrackSwitchEvaluation {
  const {
    activeTrack,
    activeAdapterKey = null,
    targetTrack,
    targetAdapterKey = null,
    targetDisplayName,
    hasExistingMessages,
  } = input;

  if (!hasExistingMessages) {
    return {
      shouldShowNotice: false,
      requiresNewSession: false,
      direction: null,
      targetName: targetDisplayName,
    };
  }

  if (activeTrack === targetTrack) {
    if (targetTrack === "acp_local" && activeAdapterKey && targetAdapterKey && activeAdapterKey !== targetAdapterKey) {
      return {
        shouldShowNotice: true,
        requiresNewSession: true,
        direction: "switch_acp",
        targetName: targetDisplayName,
      };
    }
    return {
      shouldShowNotice: false,
      requiresNewSession: false,
      direction: null,
      targetName: targetDisplayName,
    };
  }

  return {
    shouldShowNotice: true,
    requiresNewSession: true,
    direction: targetTrack === "acp_local" ? "to_acp" : "to_native",
    targetName: targetDisplayName,
  };
}

function readTrackMap(): Record<string, SessionExecutionTrackMeta> {
  if (typeof window === "undefined") return {};
  try {
    const raw = window.localStorage.getItem(ACP_SESSION_TRACK_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    return parsed as Record<string, SessionExecutionTrackMeta>;
  } catch {
    return {};
  }
}

export function saveSessionExecutionTrack(
  sessionId: string | null,
  meta: SessionExecutionTrackMeta,
): void {
  if (typeof window === "undefined") return;
  const key = sessionId?.trim() || "__global__";
  const map = readTrackMap();
  map[key] = meta;
  try {
    window.localStorage.setItem(ACP_SESSION_TRACK_STORAGE_KEY, JSON.stringify(map));
  } catch {
    /* Storage is optional */
  }
}

export function readSessionExecutionTrack(
  sessionId: string | null,
): SessionExecutionTrackMeta | null {
  const map = readTrackMap();
  const key = sessionId?.trim() || "__global__";
  if (Object.prototype.hasOwnProperty.call(map, key)) {
    return map[key] ?? null;
  }
  if (!sessionId && Object.prototype.hasOwnProperty.call(map, "__global__")) {
    return map.__global__ ?? null;
  }
  return null;
}

export function acpAdapterKey(adapterId: AcpAdapterId, customId?: string): string {
  return adapterId === "custom" && customId ? `custom:${customId}` : adapterId;
}

/**
 * Determines whether a selected local ACP adapter can send independently of
 * native model channel readiness. Custom ACP adapters with a valid absolute
 * executable path remain sendable even before a Settings handshake probe
 * caches `status === "ready"`.
 */
export function isAcpAdapterReadyToSend(
  adapter: AcpPickerAdapterItem | null | undefined,
): boolean {
  if (!adapter || !adapter.enabled) return false;
  if (adapter.status === "ready") return true;
  if (adapter.adapterId === "custom") {
    const exe = (
      adapter.customExecutableOverride ||
      adapter.resolvedExecutable ||
      adapter.executable ||
      ""
    ).trim();
    return exe.length > 0 && validateCustomAcpExecutable(exe).ok;
  }
  return false;
}

/**
 * Resolves the target session ID for a native `bridge.agent.*` send.
 * Honors an explicit `targetSessionOverride: null` (never falling back to
 * `activeSessionId` via `??`) and coerces synthetic `acp-ui-*` IDs to `null`
 * so they can never hit native backend endpoints.
 */
export function resolveNativeTargetSessionId(
  options: { targetSessionOverride?: string | null } | undefined,
  activeSessionId: string | null | undefined,
): string | null {
  const hasExplicitOverride =
    options !== undefined &&
    Object.prototype.hasOwnProperty.call(options, "targetSessionOverride");
  const candidate = hasExplicitOverride
    ? (options.targetSessionOverride ?? null)
    : (activeSessionId ?? null);
  if (!candidate || isSyntheticAcpUiSessionId(candidate)) {
    return null;
  }
  return candidate;
}

export interface AcpPromptContinuationSnapshot {
  originAcpSessionId: string;
  originUiSessionId: string;
  originRunId: string;
}

/**
 * Fences async continuations after `await acpSessionPrompt(...)` so switching
 * sessions or starting a new chat prevents stale conclusions, errors, or
 * run-state cleanup from leaking onto the newly active conversation.
 */
export function isAcpPromptContinuationCurrent(
  origin: AcpPromptContinuationSnapshot,
  current: {
    activeAcpSessionId: string | null;
    activeUiSessionId: string | null;
    activeRunId?: string | null;
  },
  options?: { requireMatchingRunId?: boolean },
): boolean {
  if (current.activeAcpSessionId !== origin.originAcpSessionId) return false;
  if (current.activeUiSessionId !== origin.originUiSessionId) return false;
  if (options?.requireMatchingRunId && current.activeRunId !== origin.originRunId) {
    return false;
  }
  return true;
}

export type AcpRewindPolicy = "close_and_restart" | "refuse_mid_thread";

/**
 * ACP v1 has no server-side mid-thread rewind. Truncating back to turn 0
 * closes the subprocess cleanly before restarting; truncating mid-thread is
 * refused so displayed history never diverges from subprocess memory.
 */
export function resolveAcpRewindPolicy(keptEventCount: number): AcpRewindPolicy {
  return keptEventCount === 0 ? "close_and_restart" : "refuse_mid_thread";
}

/**
 * Strips the synthetic `acp-ui-` prefix so backend MCP / code-runner queries
 * receive the raw ACP session ID; native session IDs pass through unchanged.
 */
export function toBackendSessionIdForAcp(
  sessionId: string | null | undefined,
): string | null {
  if (typeof sessionId !== "string") return null;
  const trimmed = sessionId.trim();
  if (!trimmed) return null;
  if (trimmed.startsWith(ACP_UI_SESSION_PREFIX)) {
    const stripped = trimmed.slice(ACP_UI_SESSION_PREFIX.length);
    return stripped || null;
  }
  return trimmed;
}

/**
 * Resolves the `MapWorkspaceId` (`agent:<id>`) for a backend session ID.
 * When the active UI session is the synthetic ACP counterpart (`acp-ui-<id>`),
 * maps layers into `agent:acp-ui-<id>` so they appear in the active split map.
 */
export function toAgentMapWorkspaceIdForSession(
  sessionId: string | null | undefined,
  activeSessionId?: string | null,
): `agent:${string}` | null {
  const trimmed = typeof sessionId === "string" ? sessionId.trim() : "";
  if (!trimmed) {
    const active = typeof activeSessionId === "string" ? activeSessionId.trim() : "";
    return active ? `agent:${active}` : null;
  }
  if (trimmed.startsWith(ACP_UI_SESSION_PREFIX)) {
    return `agent:${trimmed}`;
  }
  const syntheticCounterpart = `${ACP_UI_SESSION_PREFIX}${trimmed}`;
  if (activeSessionId === syntheticCounterpart) {
    return `agent:${syntheticCounterpart}`;
  }
  return `agent:${trimmed}`;
}
