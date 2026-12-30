export type UsageTimeWindow = "day" | "week" | "month" | "year" | "all";
export type UsageDisplayMode = "tokens" | "cost";

export interface DailyUsageSeriesPoint {
  date: string;
  prompt_tokens: number;
  input_new_tokens?: number;
  cached_tokens?: number;
  cache_creation_tokens?: number;
  completion_tokens: number;
  reasoning_tokens: number;
  runs: number;
  download_bytes: number;
}

export interface ToolUsageBreakdownRow {
  tool_id: string;
  call_count: number;
  success_count: number;
}

export interface ProviderDownloadBreakdownRow {
  source_id: string;
  display_name: string;
  task_count: number;
  bytes_transferred: number;
}

export interface GeeQuotaStatusSummary {
  configured: boolean;
  verified: boolean;
  project_id?: string | null;
  auth_mode: string;
}

export interface TopSessionUsageItem {
  session_id: string;
  title: string;
  model: string;
  run_count: number;
  total_tokens: number;
  input_new_tokens?: number;
  cached_tokens?: number;
  cache_creation_tokens?: number;
  completion_tokens?: number;
  reasoning_tokens?: number;
  cache_hit_ratio: number;
  updated_at: string;
}

export interface ModelUsageBreakdownItem {
  route: string;
  channel_id: string;
  model_id: string;
  is_local?: boolean;
  run_count: number;
  model_calls: number;
  tool_calls: number;
  prompt_tokens: number;
  input_new_tokens?: number;
  completion_tokens: number;
  reasoning_tokens: number;
  cached_tokens: number;
  cache_creation_tokens?: number;
  total_tokens: number;
}

export interface UsageAnalyticsDashboardStats {
  collected_at?: string;
  time_window?: UsageTimeWindow;
  sqlite_size_bytes?: number;
  session_count?: number;
  workspace_count?: number;
  prompt_tokens: number;
  input_new_tokens?: number;
  completion_tokens: number;
  reasoning_tokens: number;
  cached_tokens: number;
  cache_creation_tokens?: number;
  total_tokens: number;
  run_count: number;
  download_total_tasks: number;
  download_completed_tasks: number;
  download_active_tasks: number;
  download_failed_tasks: number;
  download_transferred_bytes: number;
  model_breakdown?: ModelUsageBreakdownItem[];
  daily_series?: DailyUsageSeriesPoint[];
  tool_breakdown?: ToolUsageBreakdownRow[];
  provider_download_breakdown?: ProviderDownloadBreakdownRow[];
  top_sessions?: TopSessionUsageItem[];
  gee_quota_status?: GeeQuotaStatusSummary | null;
}

export interface FiveWayTokenCounts {
  inputNew: number;
  cacheRead: number;
  cacheCreation: number;
  output: number;
  reasoning: number;
  promptTotal: number;
  total: number;
  cacheHitRatio: number;
}

export type FiveWayCategoryKey =
  | "inputNew"
  | "cacheRead"
  | "cacheCreation"
  | "output"
  | "reasoning";

export const FIVE_WAY_KEYS: readonly FiveWayCategoryKey[] = [
  "inputNew",
  "cacheRead",
  "cacheCreation",
  "output",
  "reasoning",
] as const;

/** Quiet scientific mineral palette (accessible luminance steps across Light & Dark themes). */
export const FIVE_WAY_COLORS: Readonly<Record<FiveWayCategoryKey, string>> = {
  inputNew: "#3b76b8",
  cacheRead: "#199374",
  cacheCreation: "#c88a2e",
  output: "#5d64c2",
  reasoning: "#8e63a8",
};

export const MODEL_FLOW_PALETTE: readonly string[] = [
  "#3b76b8",
  "#2b8a78",
  "#6870b8",
  "#b87e34",
  "#8c5f9e",
  "#6b7a8c",
] as const;

const DISPLAY_MODE_STORAGE_KEY = "eostage.usageAnalytics.displayMode.v1";

function safeCount(value: number | undefined | null): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) return 0;
  return Math.round(value);
}

export function resolveFiveWayTokens(source: {
  prompt_tokens?: number;
  input_new_tokens?: number;
  cached_tokens?: number;
  cache_creation_tokens?: number;
  completion_tokens?: number;
  reasoning_tokens?: number;
  total_tokens?: number;
} | null | undefined): FiveWayTokenCounts {
  if (!source) {
    return {
      inputNew: 0,
      cacheRead: 0,
      cacheCreation: 0,
      output: 0,
      reasoning: 0,
      promptTotal: 0,
      total: 0,
      cacheHitRatio: 0,
    };
  }
  const prompt = safeCount(source.prompt_tokens);
  const cacheRead = safeCount(source.cached_tokens);
  const cacheCreation = safeCount(source.cache_creation_tokens);
  const output = safeCount(source.completion_tokens);
  const reasoning = safeCount(source.reasoning_tokens);
  const explicitInputNew =
    typeof source.input_new_tokens === "number" &&
    Number.isFinite(source.input_new_tokens) &&
    source.input_new_tokens >= 0
      ? Math.round(source.input_new_tokens)
      : null;

  let inputNew: number;
  let promptTotal: number;
  if (explicitInputNew !== null && (explicitInputNew > 0 || prompt === 0 || cacheRead + cacheCreation >= prompt)) {
    inputNew = explicitInputNew;
    promptTotal = Math.max(prompt, inputNew + cacheRead + cacheCreation);
  } else if (cacheRead + cacheCreation > prompt) {
    inputNew = prompt;
    promptTotal = prompt + cacheRead + cacheCreation;
  } else {
    inputNew = Math.max(0, prompt - cacheRead - cacheCreation);
    promptTotal = prompt;
  }

  const total = Math.max(
    safeCount(source.total_tokens),
    inputNew + cacheRead + cacheCreation + output + reasoning,
  );
  const cacheHitRatio = promptTotal > 0 ? Math.min(1, Math.max(0, cacheRead / promptTotal)) : 0;

  return {
    inputNew,
    cacheRead,
    cacheCreation,
    output,
    reasoning,
    promptTotal,
    total,
    cacheHitRatio,
  };
}

export function resolveSeriesPointFiveWay(point: DailyUsageSeriesPoint): FiveWayTokenCounts {
  const hasGranularInput =
    point.input_new_tokens !== undefined ||
    point.cached_tokens !== undefined ||
    point.cache_creation_tokens !== undefined;
  if (!hasGranularInput) {
    const inputNew = safeCount(point.prompt_tokens);
    const output = safeCount(point.completion_tokens);
    const reasoning = safeCount(point.reasoning_tokens);
    return {
      inputNew,
      cacheRead: 0,
      cacheCreation: 0,
      output,
      reasoning,
      promptTotal: inputNew,
      total: inputNew + output + reasoning,
      cacheHitRatio: 0,
    };
  }
  return resolveFiveWayTokens(point);
}

/** USD per 1M tokens for verified built-in reference rate estimation (non-billing). */
export interface ReferenceModelRate {
  canonicalId: string;
  inputNewPer1M: number;
  cacheReadPer1M: number;
  cacheCreationPer1M: number;
  outputPer1M: number;
  reasoningPer1M: number;
}

const REFERENCE_MODEL_RATES: ReadonlyArray<{
  match: (normalizedModelId: string) => boolean;
  rate: ReferenceModelRate;
}> = [
  {
    match: (m) => m === "gpt-5.2" || m.startsWith("gpt-5.2-"),
    rate: {
      canonicalId: "gpt-5.2",
      inputNewPer1M: 2.5,
      cacheReadPer1M: 0.25,
      cacheCreationPer1M: 2.5,
      outputPer1M: 10.0,
      reasoningPer1M: 10.0,
    },
  },
  {
    match: (m) => m === "gpt-5-mini" || m.startsWith("gpt-5-mini-"),
    rate: {
      canonicalId: "gpt-5-mini",
      inputNewPer1M: 0.25,
      cacheReadPer1M: 0.025,
      cacheCreationPer1M: 0.25,
      outputPer1M: 2.0,
      reasoningPer1M: 2.0,
    },
  },
  {
    match: (m) => m === "gpt-5" || m.startsWith("gpt-5-20"),
    rate: {
      canonicalId: "gpt-5",
      inputNewPer1M: 1.25,
      cacheReadPer1M: 0.125,
      cacheCreationPer1M: 1.25,
      outputPer1M: 10.0,
      reasoningPer1M: 10.0,
    },
  },
  {
    match: (m) => m === "gpt-4.1-nano" || m.startsWith("gpt-4.1-nano-"),
    rate: {
      canonicalId: "gpt-4.1-nano",
      inputNewPer1M: 0.1,
      cacheReadPer1M: 0.025,
      cacheCreationPer1M: 0.1,
      outputPer1M: 0.4,
      reasoningPer1M: 0.4,
    },
  },
  {
    match: (m) => m === "gpt-4.1-mini" || m.startsWith("gpt-4.1-mini-"),
    rate: {
      canonicalId: "gpt-4.1-mini",
      inputNewPer1M: 0.4,
      cacheReadPer1M: 0.1,
      cacheCreationPer1M: 0.4,
      outputPer1M: 1.6,
      reasoningPer1M: 1.6,
    },
  },
  {
    match: (m) => m === "gpt-4.1" || m.startsWith("gpt-4.1-20"),
    rate: {
      canonicalId: "gpt-4.1",
      inputNewPer1M: 2.0,
      cacheReadPer1M: 0.5,
      cacheCreationPer1M: 2.0,
      outputPer1M: 8.0,
      reasoningPer1M: 8.0,
    },
  },
  {
    match: (m) => m === "gpt-4o-mini" || m.startsWith("gpt-4o-mini-"),
    rate: {
      canonicalId: "gpt-4o-mini",
      inputNewPer1M: 0.15,
      cacheReadPer1M: 0.075,
      cacheCreationPer1M: 0.15,
      outputPer1M: 0.6,
      reasoningPer1M: 0.6,
    },
  },
  {
    match: (m) => m === "gpt-4o" || m.startsWith("gpt-4o-20"),
    rate: {
      canonicalId: "gpt-4o",
      inputNewPer1M: 2.5,
      cacheReadPer1M: 1.25,
      cacheCreationPer1M: 2.5,
      outputPer1M: 10.0,
      reasoningPer1M: 10.0,
    },
  },
  {
    match: (m) => m === "o4-mini" || m.startsWith("o4-mini-"),
    rate: {
      canonicalId: "o4-mini",
      inputNewPer1M: 1.1,
      cacheReadPer1M: 0.275,
      cacheCreationPer1M: 1.1,
      outputPer1M: 4.4,
      reasoningPer1M: 4.4,
    },
  },
  {
    match: (m) => m === "o3" || m.startsWith("o3-20"),
    rate: {
      canonicalId: "o3",
      inputNewPer1M: 2.0,
      cacheReadPer1M: 0.5,
      cacheCreationPer1M: 2.0,
      outputPer1M: 8.0,
      reasoningPer1M: 8.0,
    },
  },
  {
    match: (m) => m.startsWith("claude-opus-4"),
    rate: {
      canonicalId: "claude-opus-4",
      inputNewPer1M: 15.0,
      cacheReadPer1M: 1.5,
      cacheCreationPer1M: 18.75,
      outputPer1M: 75.0,
      reasoningPer1M: 75.0,
    },
  },
  {
    match: (m) =>
      m.startsWith("claude-sonnet-4") ||
      m.startsWith("claude-3-7-sonnet") ||
      m.startsWith("claude-3-5-sonnet"),
    rate: {
      canonicalId: "claude-sonnet-4",
      inputNewPer1M: 3.0,
      cacheReadPer1M: 0.3,
      cacheCreationPer1M: 3.75,
      outputPer1M: 15.0,
      reasoningPer1M: 15.0,
    },
  },
  {
    match: (m) => m.startsWith("claude-haiku-4") || m.startsWith("claude-3-5-haiku"),
    rate: {
      canonicalId: "claude-haiku-4",
      inputNewPer1M: 0.8,
      cacheReadPer1M: 0.08,
      cacheCreationPer1M: 1.0,
      outputPer1M: 4.0,
      reasoningPer1M: 4.0,
    },
  },
  {
    match: (m) => m === "deepseek-reasoner" || m.startsWith("deepseek-r1"),
    rate: {
      canonicalId: "deepseek-reasoner",
      inputNewPer1M: 0.55,
      cacheReadPer1M: 0.14,
      cacheCreationPer1M: 0.55,
      outputPer1M: 2.19,
      reasoningPer1M: 2.19,
    },
  },
  {
    match: (m) => m === "deepseek-chat" || m.startsWith("deepseek-v3"),
    rate: {
      canonicalId: "deepseek-chat",
      inputNewPer1M: 0.27,
      cacheReadPer1M: 0.07,
      cacheCreationPer1M: 0.27,
      outputPer1M: 1.1,
      reasoningPer1M: 1.1,
    },
  },
  {
    match: (m) => m.startsWith("gemini-2.5-pro"),
    rate: {
      canonicalId: "gemini-2.5-pro",
      inputNewPer1M: 1.25,
      cacheReadPer1M: 0.3125,
      cacheCreationPer1M: 1.25,
      outputPer1M: 10.0,
      reasoningPer1M: 10.0,
    },
  },
  {
    match: (m) => m.startsWith("gemini-2.5-flash"),
    rate: {
      canonicalId: "gemini-2.5-flash",
      inputNewPer1M: 0.15,
      cacheReadPer1M: 0.0375,
      cacheCreationPer1M: 0.15,
      outputPer1M: 0.6,
      reasoningPer1M: 3.5,
    },
  },
];

const UNPRICED_CHANNEL_PREFIXES = new Set([
  "local",
  "ollama",
  "vllm",
  "lmstudio",
  "lm-studio",
  "llamacpp",
  "llama.cpp",
  "free",
  "guest",
]);

const LOCAL_CHANNEL_SEPARATED_PREFIXES = [
  "local-",
  "local_",
  "ollama-",
  "ollama_",
  "vllm-",
  "vllm_",
  "lmstudio-",
  "lmstudio_",
  "lm-studio-",
  "lm-studio_",
  "llamacpp-",
  "llamacpp_",
  "llama.cpp-",
  "llama.cpp_",
];

const LOOPBACK_OR_LOCAL_HOST_PATTERN =
  /(?:^|[/@])(?:localhost|127\.\d{1,3}\.\d{1,3}\.\d{1,3}|0\.0\.0\.0|\[::1\]|host\.docker\.internal|[a-z0-9-]+\.local)(?:[:/]|$)/i;

const LOCAL_MODEL_TAG_PATTERN =
  /:(?:\d+(?:\.\d+)?[bm]|latest|fp16|bf16|fp32|int[48]|q[2-8]_[0-9a-z_]+|gguf|mlx|awq|gptq|exl2|instruct(?:-[a-z0-9._-]+)?|distill(?:-[a-z0-9._-]+)?)(?:$|-)/i;

const LOCAL_MODEL_WEIGHT_PATTERN = /(?:\.gguf|-gguf|-mlx|-awq|-gptq|-exl2|-distill-)/i;

function isUnpricedChannelName(rawChannel: string | undefined): boolean {
  const channel = (rawChannel || "").trim().toLowerCase();
  if (!channel) return false;
  if (UNPRICED_CHANNEL_PREFIXES.has(channel)) return true;
  return LOCAL_CHANNEL_SEPARATED_PREFIXES.some((prefix) => channel.startsWith(prefix));
}

export interface LookupReferenceModelRateOptions {
  channelId?: string;
  isLocal?: boolean;
}

export function lookupReferenceModelRate(
  route: string,
  modelId?: string,
  options?: LookupReferenceModelRateOptions,
): ReferenceModelRate | null {
  if (options?.isLocal === true) return null;
  const normalizedRoute = route.trim().toLowerCase();
  const slashIdx = normalizedRoute.indexOf("/");
  const routePrefix = slashIdx >= 0 ? normalizedRoute.slice(0, slashIdx) : "";
  const rawModel = (modelId?.trim() || (slashIdx >= 0 ? normalizedRoute.slice(slashIdx + 1) : normalizedRoute))
    .toLowerCase()
    .split("?")[0]
    .trim();

  if (!rawModel || rawModel === "auto" || rawModel === "default") return null;
  if (isUnpricedChannelName(routePrefix) || isUnpricedChannelName(options?.channelId)) return null;
  if (
    LOOPBACK_OR_LOCAL_HOST_PATTERN.test(normalizedRoute) ||
    LOOPBACK_OR_LOCAL_HOST_PATTERN.test(rawModel)
  ) {
    return null;
  }
  if (rawModel.includes(":free") || rawModel.endsWith("-free")) return null;

  // Strip nested provider prefixes like "openai/gpt-5.2" inside aggregator routes
  const bareModel = rawModel.includes("/") ? rawModel.slice(rawModel.lastIndexOf("/") + 1) : rawModel;
  // Local quantized / Ollama / distilled model tags (e.g. deepseek-r1:8b, qwen2.5:14b,
  // llama3:latest) must remain Unpriced even when routed under a protocol prefix.
  if (LOCAL_MODEL_TAG_PATTERN.test(bareModel) || LOCAL_MODEL_WEIGHT_PATTERN.test(bareModel)) {
    return null;
  }

  for (const entry of REFERENCE_MODEL_RATES) {
    if (entry.match(bareModel)) {
      return entry.rate;
    }
  }
  return null;
}

export interface ModelCostEstimate {
  priced: boolean;
  costUsd: number | null;
  rate: ReferenceModelRate | null;
}

export function estimateModelReferenceCost(row: ModelUsageBreakdownItem): ModelCostEstimate {
  const rate = lookupReferenceModelRate(row.route, row.model_id, {
    channelId: row.channel_id,
    isLocal: row.is_local,
  });
  if (!rate) {
    return { priced: false, costUsd: null, rate: null };
  }
  const counts = resolveFiveWayTokens(row);
  const costUsd =
    (counts.inputNew / 1_000_000) * rate.inputNewPer1M +
    (counts.cacheRead / 1_000_000) * rate.cacheReadPer1M +
    (counts.cacheCreation / 1_000_000) * rate.cacheCreationPer1M +
    (counts.output / 1_000_000) * rate.outputPer1M +
    (counts.reasoning / 1_000_000) * rate.reasoningPer1M;
  return {
    priced: true,
    costUsd: Number.isFinite(costUsd) ? costUsd : 0,
    rate,
  };
}

export interface AggregateCostEstimate {
  pricedCostUsd: number | null;
  pricedModels: number;
  unpricedModels: number;
  allUnpriced: boolean;
  hasUnpriced: boolean;
}

export function estimateAggregateReferenceCost(
  rows: readonly ModelUsageBreakdownItem[] | undefined,
): AggregateCostEstimate {
  const activeRows = (rows ?? []).filter((r) => r.total_tokens > 0 || r.run_count > 0);
  if (activeRows.length === 0) {
    return {
      pricedCostUsd: null,
      pricedModels: 0,
      unpricedModels: 0,
      allUnpriced: true,
      hasUnpriced: false,
    };
  }
  let pricedSum = 0;
  let pricedModels = 0;
  let unpricedModels = 0;
  for (const row of activeRows) {
    const est = estimateModelReferenceCost(row);
    if (est.priced && est.costUsd !== null) {
      pricedSum += est.costUsd;
      pricedModels += 1;
    } else {
      unpricedModels += 1;
    }
  }
  return {
    pricedCostUsd: pricedModels > 0 ? pricedSum : null,
    pricedModels,
    unpricedModels,
    allUnpriced: pricedModels === 0,
    hasUnpriced: unpricedModels > 0,
  };
}

export function formatReferenceCostUsd(
  costUsd: number | null | undefined,
  unpricedLabel: string,
): string {
  if (costUsd === null || costUsd === undefined || !Number.isFinite(costUsd)) {
    return unpricedLabel;
  }
  if (costUsd === 0) return "~$0.00";
  if (costUsd < 0.01) return `~$${costUsd.toFixed(4)}`;
  if (costUsd < 10) return `~$${costUsd.toFixed(2)}`;
  return `~$${costUsd.toFixed(1)}`;
}

export function formatCompactTokenCount(value: number): string {
  if (!Number.isFinite(value) || value <= 0) return "0";
  if (value >= 1_000_000_000) return `${(value / 1_000_000_000).toFixed(2)}B`;
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(2)}M`;
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}K`;
  return String(Math.round(value));
}

export function formatShareBytes(bytes?: number | null): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes < 0) return "—";
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let val = bytes;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx += 1;
  }
  return `${val >= 100 || idx === 0 ? Math.round(val) : val.toFixed(1)} ${units[idx]}`;
}

export function getUsageDisplayModePref(): UsageDisplayMode {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      const saved = window.localStorage.getItem(DISPLAY_MODE_STORAGE_KEY);
      if (saved === "cost" || saved === "tokens") return saved;
    }
  } catch {
    // ignore storage errors
  }
  return "tokens";
}

export function setUsageDisplayModePref(mode: UsageDisplayMode): void {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      window.localStorage.setItem(DISPLAY_MODE_STORAGE_KEY, mode);
    }
  } catch {
    // ignore storage errors
  }
}

export interface ScrubbedShareCardModelRow {
  label: string;
  tokens: number;
  ratio: number;
}

export interface ScrubbedShareCardPayload {
  timeWindow: UsageTimeWindow;
  totalTokens: number;
  runCount: number;
  fiveWay: FiveWayTokenCounts;
  cacheHitPct: number;
  costEstimate: AggregateCostEstimate;
  downloadTasks: number;
  downloadBytes: number;
  topModels: ScrubbedShareCardModelRow[];
  sparkline: number[];
}

/**
 * Strips any endpoint URLs, query parameters, credential-like tokens, or file paths
 * from a model identifier before placing it onto an exportable offline share card.
 */
export function sanitizeModelLabelForShareCard(route: string, modelId?: string): string {
  const candidate = (modelId?.trim() || route.trim()).split(/[?#]/)[0];
  if (!candidate) return "model";
  const withoutScheme = candidate
    .replace(/^[a-z]+:\/\/[^/\\]+[/\\]?/i, "")
    .replace(/^[a-z]:[/\\]+/i, "");
  const segments = withoutScheme.split(/[/\\]+/).filter(Boolean);
  const tail = segments.length > 0 ? segments[segments.length - 1] : "model";
  const cleaned = tail.replace(/[^A-Za-z0-9._:@-]/g, "").slice(0, 36);
  if (
    !cleaned ||
    /^(sk[-_]|gh[pousr]_|AIza|AKIA|ASIA|hf_|xai-|gsk_|eyJ|Bearer)/i.test(cleaned)
  ) {
    return "custom-model";
  }
  return cleaned;
}

/**
 * Builds a strictly scrubbed offline share-card payload containing ONLY aggregate
 * numeric telemetry and sanitized model names (zero paths, zero keys, zero prompts,
 * zero session titles, zero AOI coordinates).
 */
export function buildScrubbedShareCardPayload(
  stats: UsageAnalyticsDashboardStats | null,
  activeWindow: UsageTimeWindow,
): ScrubbedShareCardPayload {
  const fiveWay = resolveFiveWayTokens(stats);
  const costEstimate = estimateAggregateReferenceCost(stats?.model_breakdown);
  const mergedByLabel = new Map<string, number>();
  for (const m of stats?.model_breakdown ?? []) {
    if (m.total_tokens <= 0) continue;
    const label = sanitizeModelLabelForShareCard(m.route, m.model_id);
    mergedByLabel.set(label, (mergedByLabel.get(label) ?? 0) + m.total_tokens);
  }
  const sortedModels = [...mergedByLabel.entries()].sort(
    (a, b) => b[1] - a[1] || a[0].localeCompare(b[0]),
  );
  const modelTotal = sortedModels.reduce((acc, [, tokens]) => acc + tokens, 0);

  const topModels: ScrubbedShareCardModelRow[] = sortedModels.slice(0, 4).map(([label, tokens]) => ({
    label,
    tokens,
    ratio: modelTotal > 0 ? tokens / modelTotal : 0,
  }));

  const rawSeries = stats?.daily_series ?? [];
  const totals = rawSeries.map((pt) => resolveSeriesPointFiveWay(pt).total);
  const maxVal = Math.max(1, ...totals);
  const sparkline = totals.map((val) => (val > 0 ? Math.max(0.06, val / maxVal) : 0));

  return {
    timeWindow: activeWindow,
    totalTokens: fiveWay.total,
    runCount: safeCount(stats?.run_count),
    fiveWay,
    cacheHitPct: Number((fiveWay.cacheHitRatio * 100).toFixed(1)),
    costEstimate,
    downloadTasks: safeCount(stats?.download_total_tasks),
    downloadBytes: safeCount(stats?.download_transferred_bytes),
    topModels,
    sparkline,
  };
}
