/**
 * insarParamSuggestions.ts
 * 确定性前端结构化 InSAR 参数建议解析与差异对比工具。
 * 用于在 InSAR 诊断助手抽屉中渲染「只读参数建议卡」，用户显式点击确认后才回填步骤 01 / 步骤 04 表单。
 */

export type InsarTropoMethodValue =
  | "pyaps"
  | "opera"
  | "gacos"
  | "height_correlation"
  | "no";

export type InsarUnwrapErrorMethodValue =
  | "no"
  | "bridging"
  | "phase_closure"
  | "bridging_phase_closure";

export type InsarSuggestedParamKey =
  | "maxTemporalBaselineDays"
  | "maxPerpendicularBaselineMeters"
  | "coherenceThreshold"
  | "tropoMethod"
  | "unwrapErrorMethod"
  | "referenceLalo";

export interface InsarParamPatch {
  maxTemporalBaselineDays?: number;
  maxPerpendicularBaselineMeters?: number;
  coherenceThreshold?: number;
  tropoMethod?: InsarTropoMethodValue;
  unwrapErrorMethod?: InsarUnwrapErrorMethodValue;
  referenceLalo?: string;
}

export interface InsarStep04ParamsSnapshot {
  coherenceThreshold: string;
  tropoMethod: InsarTropoMethodValue;
  unwrapErrorMethod: InsarUnwrapErrorMethodValue;
  referenceLalo: string;
}

export interface InsarCurrentParamsSnapshot {
  maxTemporalBaselineDays: string;
  maxPerpendicularBaselineMeters: string;
  coherenceThreshold: string;
  tropoMethod: InsarTropoMethodValue;
  unwrapErrorMethod: InsarUnwrapErrorMethodValue;
  referenceLalo: string;
}

export interface InsarParamSuggestionItem {
  key: InsarSuggestedParamKey;
  targetStep: "step01" | "step04";
  suggestedValue: string | number;
  rationale?: string;
}

export interface InsarParamSuggestionBlock {
  id: string;
  items: InsarParamSuggestionItem[];
  patch: InsarParamPatch;
  rationale?: string;
  targetSteps: Array<"step01" | "step04">;
}

export interface InsarParamSuggestionDiffRow {
  key: InsarSuggestedParamKey;
  targetStep: "step01" | "step04";
  currentValue: string;
  suggestedValue: string;
  changed: boolean;
  rationale?: string;
}

const VALID_TROPO_METHODS = new Set<InsarTropoMethodValue>([
  "pyaps",
  "opera",
  "gacos",
  "height_correlation",
  "no",
]);

const VALID_UNWRAP_METHODS = new Set<InsarUnwrapErrorMethodValue>([
  "no",
  "bridging",
  "phase_closure",
  "bridging_phase_closure",
]);

const KEY_ALIASES: Record<string, InsarSuggestedParamKey> = {
  maxTemporalBaselineDays: "maxTemporalBaselineDays",
  max_temporal_baseline_days: "maxTemporalBaselineDays",
  maxPerpendicularBaselineMeters: "maxPerpendicularBaselineMeters",
  max_perpendicular_baseline_meters: "maxPerpendicularBaselineMeters",
  maxBperpMeters: "maxPerpendicularBaselineMeters",
  coherenceThreshold: "coherenceThreshold",
  coherence_threshold: "coherenceThreshold",
  tropoMethod: "tropoMethod",
  tropo_method: "tropoMethod",
  unwrapErrorMethod: "unwrapErrorMethod",
  unwrap_error_method: "unwrapErrorMethod",
  referenceLalo: "referenceLalo",
  reference_lalo: "referenceLalo",
};

const PARAM_TARGET_STEP: Record<InsarSuggestedParamKey, "step01" | "step04"> = {
  maxTemporalBaselineDays: "step01",
  maxPerpendicularBaselineMeters: "step01",
  coherenceThreshold: "step04",
  tropoMethod: "step04",
  unwrapErrorMethod: "step04",
  referenceLalo: "step04",
};

function sanitizeString(value: unknown, maxLen = 280): string | undefined {
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  if (!trimmed) return undefined;
  return trimmed.length > maxLen ? `${trimmed.slice(0, maxLen - 1)}…` : trimmed;
}

const DECIMAL_NUMBER_RE = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/;

function parseStrictDecimal(raw: unknown): number | null {
  if (typeof raw === "number") {
    return Number.isFinite(raw) ? raw : null;
  }
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (!trimmed || !DECIMAL_NUMBER_RE.test(trimmed)) return null;
    const n = Number(trimmed);
    return Number.isFinite(n) ? n : null;
  }
  return null;
}

function validateReferenceLalo(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed.toLowerCase() === "auto") return "auto";
  const parts = trimmed.split(/[,\s]+/).filter(Boolean);
  if (parts.length !== 2) return null;
  const lat = parseStrictDecimal(parts[0]);
  const lon = parseStrictDecimal(parts[1]);
  if (
    lat === null ||
    lon === null ||
    lat < -90 ||
    lat > 90 ||
    lon < -180 ||
    lon > 180
  ) {
    return null;
  }
  return `${lat}, ${lon}`;
}

function validateParamValue(
  key: InsarSuggestedParamKey,
  raw: unknown,
): string | number | null {
  switch (key) {
    case "maxTemporalBaselineDays": {
      const n = parseStrictDecimal(raw);
      if (n === null || n < 0 || n > 3650) return null;
      return Math.round(n);
    }
    case "maxPerpendicularBaselineMeters": {
      const n = parseStrictDecimal(raw);
      if (n === null || n < 0 || n > 2000) return null;
      return Math.round(n);
    }
    case "coherenceThreshold": {
      const n = parseStrictDecimal(raw);
      if (n === null || n <= 0 || n > 1) return null;
      return Number(n.toFixed(3));
    }
    case "tropoMethod": {
      if (typeof raw !== "string") return null;
      const norm = raw.trim().toLowerCase() as InsarTropoMethodValue;
      return VALID_TROPO_METHODS.has(norm) ? norm : null;
    }
    case "unwrapErrorMethod": {
      if (typeof raw !== "string") return null;
      const norm = raw.trim().toLowerCase() as InsarUnwrapErrorMethodValue;
      return VALID_UNWRAP_METHODS.has(norm) ? norm : null;
    }
    case "referenceLalo":
      return validateReferenceLalo(raw);
    default:
      return null;
  }
}

function parseSuggestionObject(
  rawObj: Record<string, unknown>,
  blockIndex: number,
): InsarParamSuggestionBlock | null {
  const nested =
    (rawObj.params && typeof rawObj.params === "object" && !Array.isArray(rawObj.params)
      ? (rawObj.params as Record<string, unknown>)
      : null) ??
    (rawObj.suggestions &&
    typeof rawObj.suggestions === "object" &&
    !Array.isArray(rawObj.suggestions)
      ? (rawObj.suggestions as Record<string, unknown>)
      : null) ??
    (rawObj.parameters &&
    typeof rawObj.parameters === "object" &&
    !Array.isArray(rawObj.parameters)
      ? (rawObj.parameters as Record<string, unknown>)
      : null) ??
    rawObj;

  const topRationale =
    sanitizeString(rawObj.rationale) ??
    sanitizeString(rawObj.physical_rationale) ??
    sanitizeString(rawObj.reason) ??
    sanitizeString(rawObj.summary);

  const items: InsarParamSuggestionItem[] = [];
  const patch: InsarParamPatch = {};
  const seenKeys = new Set<InsarSuggestedParamKey>();

  for (const [rawKey, rawEntry] of Object.entries(nested)) {
    const canonical = KEY_ALIASES[rawKey];
    if (!canonical || seenKeys.has(canonical)) continue;

    let rawVal: unknown = rawEntry;
    let itemRationale: string | undefined;
    if (rawEntry && typeof rawEntry === "object" && !Array.isArray(rawEntry)) {
      const rec = rawEntry as Record<string, unknown>;
      rawVal = "value" in rec ? rec.value : "suggested" in rec ? rec.suggested : undefined;
      itemRationale =
        sanitizeString(rec.rationale) ??
        sanitizeString(rec.reason) ??
        sanitizeString(rec.note);
    }

    const validated = validateParamValue(canonical, rawVal);
    if (validated === null) continue;

    seenKeys.add(canonical);
    items.push({
      key: canonical,
      targetStep: PARAM_TARGET_STEP[canonical],
      suggestedValue: validated,
      ...(itemRationale ? { rationale: itemRationale } : {}),
    });

    switch (canonical) {
      case "maxTemporalBaselineDays":
        patch.maxTemporalBaselineDays = validated as number;
        break;
      case "maxPerpendicularBaselineMeters":
        patch.maxPerpendicularBaselineMeters = validated as number;
        break;
      case "coherenceThreshold":
        patch.coherenceThreshold = validated as number;
        break;
      case "tropoMethod":
        patch.tropoMethod = validated as InsarTropoMethodValue;
        break;
      case "unwrapErrorMethod":
        patch.unwrapErrorMethod = validated as InsarUnwrapErrorMethodValue;
        break;
      case "referenceLalo":
        patch.referenceLalo = validated as string;
        break;
    }
  }

  if (items.length === 0) return null;

  const targetSteps: Array<"step01" | "step04"> = [];
  if (items.some((item) => item.targetStep === "step01")) targetSteps.push("step01");
  if (items.some((item) => item.targetStep === "step04")) targetSteps.push("step04");

  return {
    id: `insar-param-block-${blockIndex}-${items.map((i) => i.key).join("-")}`,
    items,
    patch,
    ...(topRationale ? { rationale: topRationale } : {}),
    targetSteps,
  };
}

const FENCED_BLOCK_RE = /```(insar-params|insar_params|json)\s*\n([\s\S]*?)```/gi;

/**
 * 从助手 Markdown 文本中提取确定性的 InSAR 参数建议块。
 * 仅接受合法 JSON 且至少包含 1 个受支持并校验通过的 InSAR 参数键，其余代码块一律忽略。
 */
export function parseInsarParamSuggestions(markdown: string): InsarParamSuggestionBlock[] {
  if (!markdown || typeof markdown !== "string") return [];
  const blocks: InsarParamSuggestionBlock[] = [];
  FENCED_BLOCK_RE.lastIndex = 0;
  let match: RegExpExecArray | null;
  let idx = 0;
  while ((match = FENCED_BLOCK_RE.exec(markdown)) !== null) {
    const body = (match[2] ?? "").trim();
    if (!body.startsWith("{") || !body.endsWith("}")) continue;
    try {
      const parsed = JSON.parse(body);
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) continue;
      const block = parseSuggestionObject(parsed as Record<string, unknown>, idx++);
      if (block) blocks.push(block);
    } catch {
      // Ignore malformed JSON blocks deterministically
    }
  }
  return blocks;
}

function normalizeDisplayCurrent(
  key: InsarSuggestedParamKey,
  current: InsarCurrentParamsSnapshot,
): string {
  switch (key) {
    case "maxTemporalBaselineDays":
      return current.maxTemporalBaselineDays.trim() || "0";
    case "maxPerpendicularBaselineMeters":
      return current.maxPerpendicularBaselineMeters.trim() || "0";
    case "coherenceThreshold":
      return current.coherenceThreshold.trim() || "0.4";
    case "tropoMethod":
      return current.tropoMethod;
    case "unwrapErrorMethod":
      return current.unwrapErrorMethod;
    case "referenceLalo":
      return current.referenceLalo.trim() || "auto";
  }
}

export function buildInsarParamDiffs(
  block: InsarParamSuggestionBlock,
  current: InsarCurrentParamsSnapshot,
): InsarParamSuggestionDiffRow[] {
  return block.items.map((item) => {
    const currentValue = normalizeDisplayCurrent(item.key, current);
    const suggestedValue = String(item.suggestedValue);
    const changed =
      typeof item.suggestedValue === "number"
        ? (() => {
            const curNum = parseStrictDecimal(currentValue);
            return curNum === null || curNum !== item.suggestedValue;
          })()
        : currentValue.replace(/\s+/g, "") !== suggestedValue.replace(/\s+/g, "");
    return {
      key: item.key,
      targetStep: item.targetStep,
      currentValue,
      suggestedValue,
      changed,
      ...(item.rationale ? { rationale: item.rationale } : {}),
    };
  });
}
