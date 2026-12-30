/**
 * AgentQuestionCard.tsx
 * Unified interactive inline clarification & filter-confirmation card for `ask_user_question`.
 * - Renders inline at the exact chronological position in the conversation stream.
 * - Multi-question prompts run as a compact stepped 1-by-1 wizard (only one question
 *   visible at a time) with step indicator dots/counter, Back/Next controls, and
 *   ArrowLeft/ArrowRight navigation so the card never overflows behind the composer.
 * - Smoothly settles in place into a sleek 1-2 line compact Q&A summary once answered,
 *   skipped, superseded, cancelled, or viewed in history, with an optional expand toggle
 *   to inspect the original options.
 */

import React, { useMemo, useRef, useState } from "react";
import {
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  CornerDownLeft,
  HelpCircle,
  Lock,
  MessageSquarePlus,
  MinusCircle,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import type {
  AgentQuestionAnswer,
  AgentQuestionItem,
  AgentQuestionOption,
  AgentQuestionStatus,
} from "@/lib/generated/v3-contracts";

export function isPassiveDismissQuestionOption(
  value: string,
  labelZh?: string
): boolean {
  const haystack = `${value ?? ""} ${labelZh ?? ""}`.trim().toLowerCase();
  if (!haystack) return false;
  return (
    haystack.includes("暂不下载") ||
    haystack.includes("先不下载") ||
    haystack.includes("先保留检索结果") ||
    haystack.includes("保留检索结果") ||
    haystack.includes("仅保留") ||
    haystack.includes("稍后再说") ||
    /\b(skip|cancel|keep_only|no_download|dismiss)\b/.test(haystack) ||
    haystack === "取消"
  );
}

export interface AgentQuestionCardProps {
  questionZh: string;
  options: AgentQuestionOption[];
  runId?: string;
  questionId?: string | null;
  titleZh?: string | null;
  selectedValue?: string | null;
  selectedValues?: string[];
  multiSelect?: boolean;
  allowCustom?: boolean;
  status?: AgentQuestionStatus | null;
  questions?: AgentQuestionItem[] | null;
  answers?: AgentQuestionAnswer[] | null;
  answerSummaryZh?: string | null;
  readOnly?: boolean;
  submitting?: boolean;
  variant?: "inline" | "docked";
  disabled?: boolean;
  dismissed?: boolean;
  onSelectOption?: (value: string, option: AgentQuestionOption) => void;
  onSubmitMulti?: (values: string[], options: AgentQuestionOption[]) => void;
  onSubmitAnswers?: (answers: AgentQuestionAnswer[], summaryZh: string) => void | Promise<void>;
  onDismiss?: () => void | Promise<void>;
  className?: string;
}

interface QuestionDraft {
  values: string[];
  customActive: boolean;
  customText: string;
}

const EMPTY_DRAFT: QuestionDraft = { values: [], customActive: false, customText: "" };

const DECISION_AXIS_HEADER_LOCALE: Record<string, { "zh-CN": string; en: string; ja: string }> = {
  purpose: {
    "zh-CN": "研究目的（根决策）",
    en: "Research Purpose",
    ja: "研究目的",
  },
  sar_product_level: {
    "zh-CN": "SAR 产品级别与相位能力",
    en: "SAR Product Level & Phase Capability",
    ja: "SAR プロダクトレベル・位相対応",
  },
  sar_sensor_family: {
    "zh-CN": "SAR 传感器家族",
    en: "SAR Sensor Family",
    ja: "SAR センサー系統",
  },
  optical_sensor_route: {
    "zh-CN": "光学传感器与获取路线",
    en: "Optical Sensor & Access Route",
    ja: "光学センサー・取得ルート",
  },
  time_window: {
    "zh-CN": "检索时间窗口",
    en: "Search Time Window",
    ja: "検索時間ウィンドウ",
  },
};

const DECISION_AXIS_PROMPT_LOCALE: Record<string, { "zh-CN": string; en: string; ja: string }> = {
  purpose: {
    "zh-CN": "这次数据检索主要用于什么分析？",
    en: "What is the primary analysis goal for this data search?",
    ja: "このデータ検索の主な解析目的は何ですか？",
  },
  sar_product_level: {
    "zh-CN": "需要哪种 SAR 产品级别？",
    en: "Which SAR product level do you need?",
    ja: "どの SAR プロダクトレベルが必要ですか？",
  },
  sar_sensor_family: {
    "zh-CN": "希望优先检索哪个 SAR 传感器家族？",
    en: "Which SAR sensor family would you like to prioritize?",
    ja: "どの SAR センサー系統を優先して検索しますか？",
  },
  optical_sensor_route: {
    "zh-CN": "需要哪种光学传感器与获取路线？",
    en: "Which optical sensor and data access route do you prefer?",
    ja: "どの光学センサー・取得ルートを利用しますか？",
  },
  time_window: {
    "zh-CN": "希望检索哪个时间窗口的数据？",
    en: "Which time window should the search cover?",
    ja: "どの時間ウィンドウのデータを検索しますか？",
  },
};

const DECISION_CHOICE_LABEL_LOCALE: Record<string, { "zh-CN": string; en: string; ja: string }> = {
  insar_deformation: {
    "zh-CN": "InSAR 地表形变与干涉测量",
    en: "InSAR Surface Deformation & Interferometry",
    ja: "InSAR 地表変動・干渉解析",
  },
  surface_water_backscatter: {
    "zh-CN": "地表水体、洪涝与后向散射变化",
    en: "Surface Water, Flooding & Backscatter Change",
    ja: "地表水域・洪水・後方散乱変化",
  },
  optical_monitoring: {
    "zh-CN": "光学植被、真彩色与热红外监测",
    en: "Optical Vegetation, True-Color & Thermal Monitoring",
    ja: "光学植生・トゥルーカラー・熱赤外観測",
  },
  multi_sensor_inventory: {
    "zh-CN": "多源可用数据盘点对比",
    en: "Multi-Sensor Data Availability Inventory",
    ja: "マルチソース利用可能データ棚卸し",
  },
  SLC: {
    "zh-CN": "Sentinel-1 SLC（保留复数相位）",
    en: "Sentinel-1 SLC (Complex Phase Preserved)",
    ja: "Sentinel-1 SLC（複素位相保持）",
  },
  "SLC-BURST": {
    "zh-CN": "Sentinel-1 SLC-Burst（轻量化子条带）",
    en: "Sentinel-1 SLC-Burst (Lightweight Sub-Swath)",
    ja: "Sentinel-1 SLC-Burst（軽量サブスワス）",
  },
  NISAR_RSLC_GSLC_GUNW: {
    "zh-CN": "NISAR RSLC / GSLC / GUNW",
    en: "NISAR RSLC / GSLC / GUNW",
    ja: "NISAR RSLC / GSLC / GUNW",
  },
  NISAR_RSLC: {
    "zh-CN": "NISAR L 与 S 波段 L1 RSLC",
    en: "NISAR L/S-Band L1 RSLC",
    ja: "NISAR L/Sバンド L1 RSLC",
  },
  ALOS2_L1_1: {
    "zh-CN": "ALOS-2 PALSAR-2 ScanSAR L1.1",
    en: "ALOS-2 PALSAR-2 ScanSAR L1.1",
    ja: "ALOS-2 PALSAR-2 ScanSAR L1.1",
  },
  GRD: {
    "zh-CN": "Sentinel-1 GRD（仅幅度，不可干涉）",
    en: "Sentinel-1 GRD (Amplitude Only, Non-Interferometric)",
    ja: "Sentinel-1 GRD（振幅のみ・干渉不可）",
  },
  "sentinel-1": {
    "zh-CN": "Sentinel-1（C 波段）",
    en: "Sentinel-1 (C-Band)",
    ja: "Sentinel-1（Cバンド）",
  },
  nisar: {
    "zh-CN": "NISAR（L 与 S 波段）",
    en: "NISAR (L & S-Band)",
    ja: "NISAR（L・Sバンド）",
  },
  "alos-2": {
    "zh-CN": "ALOS-2 PALSAR-2（L 波段）",
    en: "ALOS-2 PALSAR-2 (L-Band)",
    ja: "ALOS-2 PALSAR-2（Lバンド）",
  },
  "sentinel-2-l2a": {
    "zh-CN": "Sentinel-2 L2A（10m 整景下载）",
    en: "Sentinel-2 L2A (10m Full Scene Download)",
    ja: "Sentinel-2 L2A（10m フルシーン取得）",
  },
  "landsat-c2-l2-download": {
    "zh-CN": "Landsat Collection 2 L2（30m 整景下载）",
    en: "Landsat Collection 2 L2 (30m Full Scene Download)",
    ja: "Landsat Collection 2 L2（30m フルシーン取得）",
  },
  "gee-cloud-optical": {
    "zh-CN": "GEE 云端 L8 / L9 C2 T1 L2 与 S2 SR",
    en: "GEE Cloud L8/L9 C2 T1 L2 & S2 SR",
    ja: "GEE クラウド L8/L9 C2 T1 L2・S2 SR",
  },
  "optical-compare-both": {
    "zh-CN": "并列检索 Sentinel-2 与 Landsat C2",
    en: "Compare Sentinel-2 & Landsat C2 Side by Side",
    ja: "Sentinel-2 と Landsat C2 を並列検索",
  },
  recent_3m: {
    "zh-CN": "最近 3 个月",
    en: "Last 3 Months",
    ja: "直近3か月",
  },
  recent_6m: {
    "zh-CN": "最近 6 个月",
    en: "Last 6 Months",
    ja: "直近6か月",
  },
  recent_1y: {
    "zh-CN": "最近 1 年",
    en: "Last 1 Year",
    ja: "直近1年",
  },
};

export function localizeDecisionAxisHeader(
  questionId: string,
  rawHeader: string | null | undefined,
  locale: "zh-CN" | "en" | "ja",
): string {
  const mapped = DECISION_AXIS_HEADER_LOCALE[questionId];
  const trimmed = rawHeader?.trim() || "";
  if (locale === "zh-CN") {
    return trimmed || mapped?.["zh-CN"] || "";
  }
  if (mapped) return mapped[locale];
  return trimmed;
}

export function localizeDecisionAxisPrompt(
  questionId: string,
  rawPrompt: string | null | undefined,
  locale: "zh-CN" | "en" | "ja",
): string | null {
  const mapped = DECISION_AXIS_PROMPT_LOCALE[questionId];
  const trimmed = rawPrompt?.trim() || "";
  if (locale === "zh-CN") {
    return trimmed || mapped?.["zh-CN"] || null;
  }
  if (mapped) return mapped[locale];
  return trimmed || null;
}

export function localizeDecisionOptionLabel(
  opt: Pick<AgentQuestionOption, "value" | "label_zh">,
  locale: "zh-CN" | "en" | "ja",
): string {
  const mapped = DECISION_CHOICE_LABEL_LOCALE[opt.value];
  const trimmed = opt.label_zh?.trim() || "";
  if (locale === "zh-CN") {
    return trimmed || mapped?.["zh-CN"] || opt.value;
  }
  if (mapped) return mapped[locale];
  return trimmed || opt.value;
}

export function localizeDecisionOptionDescription(
  rawDesc: string | null | undefined,
  _locale: "zh-CN" | "en" | "ja",
): string | null {
  const trimmed = typeof rawDesc === "string" ? rawDesc.trim() : "";
  return trimmed || null;
}

function draftHasAnswer(draft: QuestionDraft | undefined): boolean {
  if (!draft) return false;
  return draft.values.length > 0 || (draft.customActive && draft.customText.trim().length > 0);
}

export function AgentQuestionCard({
  questionZh,
  options,
  questionId,
  titleZh,
  selectedValue: controlledSelected,
  selectedValues: controlledMultiSelected,
  multiSelect = false,
  allowCustom = true,
  status = null,
  questions = null,
  answers = null,
  answerSummaryZh = null,
  readOnly = false,
  submitting = false,
  variant = "inline",
  disabled = false,
  dismissed = false,
  onSelectOption,
  onSubmitMulti,
  onSubmitAnswers,
  onDismiss,
  className,
}: AgentQuestionCardProps) {
  const { t, locale } = useI18n();
  const colonSep = locale === "zh-CN" ? "：" : ": ";
  const listSep = locale === "zh-CN" ? "、" : ", ";
  const [internalSelected, setInternalSelected] = useState<string | null>(null);
  const [internalMulti, setInternalMulti] = useState<string[]>([]);
  const [draftByQid, setDraftByQid] = useState<Record<string, QuestionDraft>>({});
  const [activeQuestionIdx, setActiveQuestionIdx] = useState<number>(0);
  const [activeOptionIdx, setActiveOptionIdx] = useState<number>(-1);
  const [settledExpanded, setSettledExpanded] = useState<boolean>(false);
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const pendingFocusFirstRef = useRef<boolean>(false);

  const normalizedQuestions: AgentQuestionItem[] = useMemo(() => {
    if (questions && questions.length > 0) {
      return questions;
    }
    return [
      {
        id: "q1",
        header_zh: titleZh ?? null,
        question_zh: questionZh,
        multi_select: multiSelect,
        allow_custom: allowCustom,
        options,
      },
    ];
  }, [allowCustom, multiSelect, options, questionZh, questions, titleZh]);

  const totalQuestions = normalizedQuestions.length;
  const isMultiQuestion = totalQuestions > 1;
  const safeQuestionIdx = Math.max(0, Math.min(activeQuestionIdx, totalQuestions - 1));
  const currentQuestion = normalizedQuestions[safeQuestionIdx];
  const isFirstQuestion = safeQuestionIdx === 0;
  const isLastQuestion = safeQuestionIdx === totalQuestions - 1;

  const settledStatus: AgentQuestionStatus | null =
    status && status !== "waiting"
      ? status
      : dismissed
        ? "dismissed"
        : answers && answers.length > 0
          ? "answered"
          : null;
  const isLocked = Boolean(readOnly || settledStatus !== null);
  const isDismissed = Boolean(dismissed || settledStatus === "dismissed");
  const interactionDisabled = Boolean(isLocked || disabled || submitting);

  const effectiveSelected =
    controlledSelected !== undefined ? controlledSelected : internalSelected;
  const effectiveMulti =
    controlledMultiSelected !== undefined ? controlledMultiSelected : internalMulti;

  const hasLegacySelection = multiSelect
    ? effectiveMulti.length > 0
    : Boolean(effectiveSelected && effectiveSelected.trim().length > 0);
  const hasAnySettledSelection = isLocked || hasLegacySelection;
  const isStructuredSubmitMode = Boolean(onSubmitAnswers);

  const getDraft = (qid: string): QuestionDraft => draftByQid[qid] ?? EMPTY_DRAFT;

  const buildStructuredAnswers = (
    overrideMap?: Record<string, QuestionDraft>
  ): { list: AgentQuestionAnswer[]; summary: string; answeredCount: number } => {
    const source = overrideMap ?? draftByQid;
    const list: AgentQuestionAnswer[] = [];
    const summaryParts: string[] = [];
    let answeredCount = 0;

    for (const q of normalizedQuestions) {
      const draft = source[q.id] ?? EMPTY_DRAFT;
      const chosenOpts = q.options.filter((opt) => draft.values.includes(opt.value));
      const localizedLabels = chosenOpts.map((opt) => localizeDecisionOptionLabel(opt, locale));
      const customTrimmed = draft.customActive ? draft.customText.trim() : "";
      if (chosenOpts.length > 0 || customTrimmed.length > 0) {
        answeredCount += 1;
        list.push({
          question_id: q.id,
          values: chosenOpts.map((opt) => opt.value),
          labels_zh: localizedLabels,
          custom_text: customTrimmed.length > 0 ? customTrimmed : null,
        });
        const itemParts = [...localizedLabels];
        if (customTrimmed.length > 0) itemParts.push(customTrimmed);
        const localizedHeader = localizeDecisionAxisHeader(q.id, q.header_zh, locale);
        const prefix = localizedHeader ? `${localizedHeader}${colonSep}` : "";
        summaryParts.push(`${prefix}${itemParts.join(listSep)}`);
      }
    }
    return {
      list,
      summary: summaryParts.join(" · "),
      answeredCount,
    };
  };

  const { answeredCount, list: currentAnswers, summary: currentSummary } = useMemo(
    () => buildStructuredAnswers(),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [draftByQid, normalizedQuestions, locale]
  );

  const focusStepFirstOption = (focusFirst = true) => {
    setActiveOptionIdx(focusFirst ? 0 : -1);
    pendingFocusFirstRef.current = focusFirst;
    queueMicrotask(() => {
      if (pendingFocusFirstRef.current) {
        pendingFocusFirstRef.current = false;
        optionRefs.current[0]?.focus();
      }
    });
  };

  const goToQuestion = (targetIdx: number, focusFirst = false) => {
    const clamped = Math.max(0, Math.min(targetIdx, totalQuestions - 1));
    if (clamped === safeQuestionIdx) return;
    optionRefs.current = [];
    setActiveQuestionIdx(clamped);
    focusStepFirstOption(focusFirst);
  };

  const handleOptionClick = (q: AgentQuestionItem, opt: AgentQuestionOption) => {
    if (interactionDisabled) return;

    if (!onSubmitAnswers) {
      if (q.multi_select || multiSelect) {
        setInternalMulti((prev) =>
          prev.includes(opt.value)
            ? prev.filter((item) => item !== opt.value)
            : [...prev, opt.value]
        );
        return;
      }
      setInternalSelected(opt.value);
      onSelectOption?.(opt.value, opt);
      return;
    }

    const qMulti = Boolean(q.multi_select);
    const curDraft = getDraft(q.id);

    // Single-select without active custom input: seamless progression
    if (!qMulti && !curDraft.customActive) {
      const nextDraft: QuestionDraft = {
        values: [opt.value],
        customActive: false,
        customText: "",
      };
      const nextDraftMap = { ...draftByQid, [q.id]: nextDraft };
      setDraftByQid(nextDraftMap);

      if (!isMultiQuestion) {
        const localizedLabel = localizeDecisionOptionLabel(opt, locale);
        const answer: AgentQuestionAnswer = {
          question_id: q.id,
          values: [opt.value],
          labels_zh: [localizedLabel],
          custom_text: null,
        };
        void onSubmitAnswers([answer], localizedLabel);
        return;
      }

      if (!isLastQuestion) {
        goToQuestion(safeQuestionIdx + 1, true);
        return;
      }

      const built = buildStructuredAnswers(nextDraftMap);
      if (built.answeredCount === totalQuestions) {
        void onSubmitAnswers(built.list, built.summary);
      }
      return;
    }

    // Multi-select or custom input active: update draft and wait for explicit Next / Submit
    setDraftByQid((prev) => {
      const cur = prev[q.id] ?? EMPTY_DRAFT;
      const nextValues = qMulti
        ? cur.values.includes(opt.value)
          ? cur.values.filter((v) => v !== opt.value)
          : [...cur.values, opt.value]
        : [opt.value];
      return {
        ...prev,
        [q.id]: {
          ...cur,
          values: nextValues,
        },
      };
    });
  };

  const handleToggleCustom = (q: AgentQuestionItem) => {
    if (interactionDisabled) return;
    setDraftByQid((prev) => {
      const cur = prev[q.id] ?? EMPTY_DRAFT;
      return {
        ...prev,
        [q.id]: {
          ...cur,
          customActive: !cur.customActive,
        },
      };
    });
  };

  const handleCustomTextChange = (qid: string, text: string) => {
    if (interactionDisabled) return;
    setDraftByQid((prev) => {
      const cur = prev[qid] ?? { values: [], customActive: true, customText: "" };
      return {
        ...prev,
        [qid]: {
          ...cur,
          customActive: true,
          customText: text,
        },
      };
    });
  };

  const handleConfirmLegacyMulti = () => {
    if (interactionDisabled || effectiveMulti.length === 0) return;
    const chosen = options.filter((opt) => effectiveMulti.includes(opt.value));
    onSubmitMulti?.(effectiveMulti, chosen);
  };

  const handleSubmitStructured = () => {
    if (interactionDisabled || !onSubmitAnswers || currentAnswers.length === 0) return;
    void onSubmitAnswers(currentAnswers, currentSummary);
  };

  const handleCardKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (interactionDisabled) return;
    const target = e.target as HTMLElement | null;
    if (
      target &&
      (target.tagName === "INPUT" ||
        target.tagName === "TEXTAREA" ||
        target.isContentEditable)
    ) {
      return;
    }

    if (isMultiQuestion && e.key === "ArrowLeft") {
      if (!isFirstQuestion) {
        e.preventDefault();
        goToQuestion(safeQuestionIdx - 1, true);
      }
      return;
    }
    if (isMultiQuestion && e.key === "ArrowRight") {
      if (!isLastQuestion) {
        e.preventDefault();
        goToQuestion(safeQuestionIdx + 1, true);
      }
      return;
    }

    const q = currentQuestion;
    if (!q || q.options.length === 0) return;

    if (e.key === "ArrowDown") {
      e.preventDefault();
      const nextIdx = activeOptionIdx < 0 ? 0 : (activeOptionIdx + 1) % q.options.length;
      setActiveOptionIdx(nextIdx);
      optionRefs.current[nextIdx]?.focus();
      return;
    }
    if (e.key === "ArrowUp") {
      e.preventDefault();
      const nextIdx =
        activeOptionIdx < 0
          ? q.options.length - 1
          : (activeOptionIdx - 1 + q.options.length) % q.options.length;
      setActiveOptionIdx(nextIdx);
      optionRefs.current[nextIdx]?.focus();
      return;
    }
    if (
      e.key === "Enter" &&
      !e.repeat &&
      !e.nativeEvent.isComposing &&
      e.target === e.currentTarget &&
      activeOptionIdx >= 0
    ) {
      e.preventDefault();
      handleOptionClick(q, q.options[activeOptionIdx]);
      return;
    }
    if (!e.ctrlKey && !e.metaKey && !e.altKey && /^[1-9]$/.test(e.key)) {
      const idx = Number(e.key) - 1;
      if (idx >= 0 && idx < q.options.length) {
        e.preventDefault();
        setActiveOptionIdx(idx);
        handleOptionClick(q, q.options[idx]);
      }
    }
  };

  const isDocked = variant === "docked";

  const statusBadge = (() => {
    if (isDismissed) {
      return { testId: "agent-question-settled-badge", text: t("agent.question.dismissedBadge") };
    }
    if (settledStatus === "answered") {
      return { testId: "agent-question-settled-badge", text: t("agent.question.answeredBadge") };
    }
    if (settledStatus === "superseded") {
      return { testId: "agent-question-settled-badge", text: t("agent.question.supersededBadge") };
    }
    if (settledStatus === "cancelled") {
      return { testId: "agent-question-settled-badge", text: t("agent.question.cancelledBadge") };
    }
    if (readOnly) {
      return { testId: "agent-question-settled-badge", text: t("agent.question.answeredBadge") };
    }
    return null;
  })();

  const resolvedSelectedForQuestion = (
    q: AgentQuestionItem
  ): { values: string[]; customText: string | null } => {
    const settledAns = answers?.find((a) => a.question_id === q.id);
    if (settledAns) {
      return {
        values: settledAns.values ?? [],
        customText: settledAns.custom_text ?? null,
      };
    }
    if (!onSubmitAnswers && normalizedQuestions.length === 1) {
      if (q.multi_select || multiSelect) {
        return { values: effectiveMulti, customText: null };
      }
      return {
        values: effectiveSelected ? [effectiveSelected] : [],
        customText: null,
      };
    }
    if (normalizedQuestions.length === 1 && effectiveSelected && isLocked) {
      return {
        values: effectiveSelected
          .split(",")
          .map((v) => v.trim())
          .filter(Boolean),
        customText: null,
      };
    }
    const draft = getDraft(q.id);
    return {
      values: draft.values,
      customText: null,
    };
  };

  const settledIcon = isDismissed ? (
    <MinusCircle className="h-4 w-4 text-sp-text-muted shrink-0" />
  ) : settledStatus === "answered" ? (
    <CheckCircle2 className="h-4 w-4 text-sp-accent shrink-0" />
  ) : (
    <Lock className="h-3.5 w-3.5 text-sp-text-muted shrink-0" />
  );

  const localizedTitle =
    titleZh && titleZh.trim().length > 0
      ? titleZh.trim()
      : t("agent.question.badge");
  const headerTitleText = localizedTitle;
  const normalizedSummary = answerSummaryZh?.trim() ?? "";

  // Compact summary line for settled state when no explicit summary string was provided
  const computedSettledSummary = useMemo(() => {
    if (normalizedSummary.length > 0) {
      return normalizedSummary;
    }
    if (!isLocked || isDismissed) return "";
    const parts: string[] = [];
    for (const q of normalizedQuestions) {
      const { values, customText } = resolvedSelectedForQuestion(q);
      const labels = q.options
        .filter((opt) => values.includes(opt.value))
        .map((opt) => localizeDecisionOptionLabel(opt, locale));
      if (customText && customText.trim()) labels.push(customText.trim());
      if (labels.length > 0) {
        const localizedHeader = localizeDecisionAxisHeader(q.id, q.header_zh, locale);
        const prefix = isMultiQuestion && localizedHeader ? `${localizedHeader}${colonSep}` : "";
        parts.push(`${prefix}${labels.join(listSep)}`);
      }
    }
    return parts.join(" · ");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [answers, colonSep, effectiveMulti, effectiveSelected, isDismissed, isLocked, isMultiQuestion, listSep, locale, normalizedQuestions, normalizedSummary]);

  const hasAnyOptionsToInspect = normalizedQuestions.some((q) => q.options.length > 0);
  const currentDraft = getDraft(currentQuestion.id);
  const currentIsMulti = Boolean(
    currentQuestion.multi_select || (!isMultiQuestion && multiSelect)
  );
  const currentAllowCustom =
    currentQuestion.allow_custom !== false && allowCustom !== false;
  const showNextButton =
    isStructuredSubmitMode &&
    !isLocked &&
    isMultiQuestion &&
    !isLastQuestion &&
    (currentIsMulti || currentDraft.customActive);
  const showSubmitAction =
    isStructuredSubmitMode &&
    !isLocked &&
    ((isMultiQuestion && isLastQuestion) ||
      (!isMultiQuestion && (currentIsMulti || currentDraft.customActive || currentDraft.values.length > 0)));
  const showFooterBar =
    !isLocked &&
    ((isStructuredSubmitMode &&
      (Boolean(onDismiss) || (isMultiQuestion && !isFirstQuestion) || showNextButton || showSubmitAction)) ||
      (!onSubmitAnswers && currentIsMulti) ||
      currentQuestion.options.length > 0);

  const showCurrentPrompt =
    currentQuestion.question_zh &&
    (isMultiQuestion ||
      !titleZh ||
      currentQuestion.question_zh.trim() !== titleZh.trim());

  const optionTestId = (qIdx: number, optIdx: number) =>
    qIdx === 0 ? `agent-question-option-${optIdx}` : `agent-question-${qIdx}-option-${optIdx}`;

  // Ultra-clean compact settled state: 1-2 lines by default with optional expand toggle
  if (isLocked) {
    return (
      <div
        data-testid="agent-question-card"
        data-variant={variant}
        data-status={settledStatus ?? "readonly"}
        data-question-id={questionId ?? undefined}
        data-readonly="true"
        data-dismissed={isDismissed ? "true" : "false"}
        className={cn(
          "flex flex-col w-full rounded-xl border border-sp-line/80 bg-sp-surface/60 overflow-hidden transition-colors duration-fast ease-sp",
          className
        )}
      >
        <div className="flex items-center justify-between gap-2.5 px-3.5 py-2.5 min-w-0">
          <div className="flex items-center gap-2 min-w-0 flex-1">
            {settledIcon}
            <span className="text-xs font-semibold text-sp-text-secondary truncate shrink-0 max-w-[40%]">
              {headerTitleText}
            </span>
            {!isDismissed && computedSettledSummary.length > 0 && (
              <span
                data-testid="agent-question-answer-summary"
                className="min-w-0 truncate rounded-md border border-sp-accent/25 bg-sp-accent/10 px-2 py-0.5 text-xs font-medium text-sp-text select-text"
                title={t("agent.question.selected", { label: computedSettledSummary })}
              >
                {t("agent.question.selected", { label: computedSettledSummary })}
              </span>
            )}
          </div>

          <div className="flex items-center gap-2 shrink-0">
            {statusBadge && (
              <span
                data-testid={statusBadge.testId}
                className="text-xs font-medium text-sp-text-muted shrink-0"
              >
                {statusBadge.text}
              </span>
            )}
            {hasAnyOptionsToInspect && (
              <button
                type="button"
                data-testid="agent-question-expand-details"
                aria-expanded={settledExpanded}
                onClick={() => setSettledExpanded((prev) => !prev)}
                className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-xs font-medium text-sp-text-muted hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast cursor-pointer shrink-0"
              >
                <span>
                  {settledExpanded
                    ? t("agent.question.hideOptions")
                    : t("agent.question.showOptions")}
                </span>
                <ChevronDown
                  className={cn(
                    "h-3.5 w-3.5 shrink-0 transition-transform duration-fast",
                    settledExpanded && "rotate-180"
                  )}
                />
              </button>
            )}
          </div>
        </div>

        {settledExpanded && (
          <div className="flex flex-col gap-2 border-t border-sp-line/60 px-3.5 py-2.5">
            {normalizedQuestions.map((q, qIdx) => {
              const { values: qSelectedValues, customText: settledCustomText } =
                resolvedSelectedForQuestion(q);
              return (
                <div
                  key={`${q.id}-${qIdx}`}
                  data-testid={`agent-question-item-${qIdx}`}
                  className={cn(
                    "flex flex-col gap-1.5",
                    isMultiQuestion && qIdx > 0 && "pt-2 border-t border-sp-line/60"
                  )}
                >
                  <div className="flex flex-wrap items-baseline gap-1.5">
                    {isMultiQuestion && (
                      <span className="text-xs font-semibold text-sp-text-secondary tabular-nums">
                        {qIdx + 1}. {localizeDecisionAxisHeader(q.id, q.header_zh, locale)}
                      </span>
                    )}
                    {(() => {
                      const settledPrompt = localizeDecisionAxisPrompt(q.id, q.question_zh, locale);
                      return settledPrompt ? (
                        <span className="text-xs text-sp-text-secondary select-text">
                          {settledPrompt}
                        </span>
                      ) : null;
                    })()}
                  </div>
                  {q.options.length > 0 && (
                    <div
                      data-testid={qIdx === 0 ? "agent-question-options" : undefined}
                      className="flex flex-wrap items-center gap-1.5"
                    >
                      {q.options.map((opt, idx) => {
                        const isSelected = qSelectedValues.includes(opt.value);
                        const optLabel = localizeDecisionOptionLabel(opt, locale);
                        const optDesc = localizeDecisionOptionDescription(opt.description_zh, locale);
                        return (
                          <button
                            key={`${opt.value}-${idx}`}
                            type="button"
                            data-testid={optionTestId(qIdx, idx)}
                            data-option-value={opt.value}
                            aria-pressed={isSelected}
                            disabled
                            title={optDesc ?? undefined}
                            className={cn(
                              "inline-flex items-start gap-1.5 rounded-md border px-2 py-1 text-left text-xs cursor-default",
                              isSelected
                                ? "border-sp-accent/35 bg-sp-accent/10 text-sp-text font-medium"
                                : "border-transparent bg-sp-surface-muted/50 text-sp-text-muted"
                            )}
                          >
                            {isSelected && (
                              <Check className="mt-0.5 h-3 w-3 shrink-0 text-sp-accent" />
                            )}
                            <span className="flex flex-col gap-0.5 min-w-0">
                              <span>{optLabel}</span>
                              {optDesc && (
                                <span className="text-xs font-normal leading-[1.4] text-sp-text-muted">
                                  {optDesc}
                                </span>
                              )}
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  )}
                  {settledCustomText && settledCustomText.trim() !== computedSettledSummary && (
                    <div className="text-xs text-sp-text-secondary bg-sp-surface-muted/70 rounded-md px-2.5 py-1 select-text">
                      {t("agent.question.selected", { label: settledCustomText })}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
    );
  }

  // Active waiting state: stepped 1-by-1 wizard (only ONE question visible at a time)
  const { values: qSelectedValues } = resolvedSelectedForQuestion(currentQuestion);

  return (
    <div
      data-testid="agent-question-card"
      data-variant={variant}
      data-status="waiting"
      data-question-id={questionId ?? undefined}
      data-readonly="false"
      data-dismissed="false"
      data-active-step={isMultiQuestion ? `${safeQuestionIdx + 1}/${totalQuestions}` : undefined}
      tabIndex={-1}
      onKeyDown={handleCardKeyDown}
      className={cn(
        "flex flex-col w-full rounded-xl border overflow-hidden transition-colors duration-fast ease-sp focus:outline-none focus-visible:ring-1 focus-visible:ring-sp-accent/50",
        isDocked
          ? "border-sp-text-muted/35 bg-sp-card shadow-overlay"
          : "border-sp-line bg-sp-card shadow-card",
        className
      )}
    >
      {/* Header */}
      <div className="flex items-center justify-between gap-2.5 px-4 py-2.5 border-b border-sp-line/70 bg-sp-surface/50">
        <div className="flex items-center gap-2 min-w-0 flex-1">
          <HelpCircle className="h-4 w-4 text-sp-accent shrink-0" />
          <span className="text-xs font-semibold text-sp-text truncate">
            {headerTitleText}
          </span>
          {currentIsMulti && (
            <span className="shrink-0 rounded-md bg-sp-surface-muted px-1.5 py-0.5 text-xs font-medium text-sp-text-muted border border-sp-line/60">
              {t("agent.question.multiSelectHint")}
            </span>
          )}
        </div>

        {isMultiQuestion && (
          <div
            data-testid="agent-question-step-indicator"
            className="flex items-center gap-2 shrink-0"
          >
            <div className="flex items-center gap-1">
              {normalizedQuestions.map((stepQ, sIdx) => {
                const isCurrent = sIdx === safeQuestionIdx;
                const isDone = draftHasAnswer(draftByQid[stepQ.id]);
                return (
                  <button
                    key={stepQ.id}
                    type="button"
                    data-testid={`agent-question-step-dot-${sIdx}`}
                    aria-label={t("agent.question.stepProgress", {
                      current: sIdx + 1,
                      total: totalQuestions,
                    })}
                    aria-current={isCurrent ? "step" : undefined}
                    disabled={interactionDisabled}
                    onClick={() => goToQuestion(sIdx, false)}
                    className={cn(
                      "inline-flex h-5 w-5 items-center justify-center rounded-full border text-xs font-medium tabular-nums transition-colors duration-fast cursor-pointer",
                      isCurrent
                        ? "border-sp-accent bg-sp-accent text-sp-canvas"
                        : isDone
                          ? "border-sp-accent/45 bg-sp-accent/15 text-sp-accent"
                          : "border-sp-line bg-sp-surface text-sp-text-muted hover:bg-sp-hover hover:text-sp-text"
                    )}
                  >
                    {isDone && !isCurrent ? (
                      <Check className="h-3 w-3 shrink-0" />
                    ) : (
                      sIdx + 1
                    )}
                  </button>
                );
              })}
            </div>
            <span className="rounded-md bg-sp-surface-muted border border-sp-line/60 px-1.5 py-0.5 text-xs font-medium text-sp-text-secondary tabular-nums">
              {t("agent.question.stepProgress", {
                current: safeQuestionIdx + 1,
                total: totalQuestions,
              })}
            </span>
          </div>
        )}
      </div>

      {/* Single active question body */}
      <div
        key={`${currentQuestion.id}-${safeQuestionIdx}`}
        data-testid={`agent-question-item-${safeQuestionIdx}`}
        className="flex flex-col px-4 py-3 gap-2.5"
      >
        {(() => {
          const currentHeader = localizeDecisionAxisHeader(
            currentQuestion.id,
            currentQuestion.header_zh,
            locale,
          );
          const showHeaderBadge = Boolean(currentHeader && currentHeader !== headerTitleText);
          const currentPromptText = localizeDecisionAxisPrompt(
            currentQuestion.id,
            currentQuestion.question_zh,
            locale,
          );
          if (!showHeaderBadge && !(showCurrentPrompt && currentPromptText)) return null;
          return (
            <div className="flex flex-wrap items-baseline gap-2">
              {showHeaderBadge && (
                <span className="inline-flex items-center rounded-md bg-sp-surface-muted border border-sp-line/60 px-1.5 py-0.5 text-xs font-semibold text-sp-text-secondary shrink-0">
                  {currentHeader}
                </span>
              )}
              {showCurrentPrompt && currentPromptText && (
                <div
                  data-testid="agent-question-prompt"
                  className="text-sm leading-[1.55] text-sp-text select-text break-words"
                >
                  {currentPromptText}
                </div>
              )}
            </div>
          );
        })()}

        {currentQuestion.options.length > 0 && (
          <div
            data-testid="agent-question-options"
            className="flex flex-col gap-1.5"
          >
            {currentQuestion.options.map((opt, idx) => {
              const isSelected = qSelectedValues.includes(opt.value);
              const isKeyFocused = activeOptionIdx === idx;
              const optLabel = localizeDecisionOptionLabel(opt, locale);
              const optDesc = localizeDecisionOptionDescription(opt.description_zh, locale);

              return (
                <button
                  key={`${opt.value}-${idx}`}
                  ref={(el) => {
                    optionRefs.current[idx] = el;
                  }}
                  type="button"
                  data-testid={optionTestId(safeQuestionIdx, idx)}
                  data-option-value={opt.value}
                  aria-pressed={isSelected}
                  disabled={interactionDisabled}
                  onFocus={() => setActiveOptionIdx(idx)}
                  onMouseEnter={() => setActiveOptionIdx(idx)}
                  onClick={() => handleOptionClick(currentQuestion, opt)}
                  className={cn(
                    "group flex w-full items-start gap-2.5 rounded-lg border px-3 py-2 text-left transition-colors duration-fast ease-sp focus:outline-none focus-visible:ring-1 focus-visible:ring-sp-accent/50",
                    !interactionDisabled && "cursor-pointer",
                    interactionDisabled && "cursor-not-allowed opacity-55",
                    isSelected
                      ? "border-sp-accent bg-sp-accent/10 text-sp-text"
                      : isKeyFocused
                        ? "border-sp-accent/45 bg-sp-hover text-sp-text"
                        : "border-sp-line bg-sp-surface/40 text-sp-text hover:border-sp-text-muted/40 hover:bg-sp-hover"
                  )}
                >
                  <span
                    aria-hidden="true"
                    className={cn(
                      "mt-0.5 inline-flex h-5 w-5 shrink-0 items-center justify-center border text-xs font-medium tabular-nums transition-colors duration-fast",
                      currentIsMulti ? "rounded-[5px]" : "rounded-md",
                      isSelected
                        ? "border-sp-accent bg-sp-accent text-sp-canvas"
                        : "border-sp-line bg-sp-card text-sp-text-secondary group-hover:border-sp-text-muted/45 group-hover:text-sp-text"
                    )}
                  >
                    {isSelected ? <Check className="h-3 w-3 shrink-0" /> : idx + 1}
                  </span>
                  <span className="flex-1 min-w-0 flex flex-col gap-0.5">
                    <span className="flex flex-wrap items-center gap-2">
                      <span className="text-xs font-medium leading-[1.45] text-sp-text">
                        {optLabel}
                      </span>
                      {!hasAnySettledSelection && opt.recommended && !isSelected && (
                        <span className="inline-flex items-center rounded bg-sp-accent/10 px-1.5 py-0.5 text-xs font-medium text-sp-accent leading-none">
                          {t("agent.question.recommended")}
                        </span>
                      )}
                    </span>
                    {optDesc && (
                      <span className="text-xs leading-[1.45] text-sp-text-muted">
                        {optDesc}
                      </span>
                    )}
                  </span>
                </button>
              );
            })}

            {isStructuredSubmitMode && currentAllowCustom && (
              <button
                type="button"
                data-testid={`agent-question-${safeQuestionIdx}-other-toggle`}
                aria-pressed={currentDraft.customActive}
                disabled={interactionDisabled}
                onClick={() => handleToggleCustom(currentQuestion)}
                className={cn(
                  "flex w-full items-center gap-2.5 rounded-lg border border-dashed px-3 py-2 text-left text-xs font-medium transition-colors duration-fast ease-sp cursor-pointer",
                  currentDraft.customActive
                    ? "border-sp-accent bg-sp-accent/10 text-sp-accent"
                    : "border-sp-text-muted/40 bg-transparent text-sp-text-secondary hover:border-sp-accent/45 hover:bg-sp-hover hover:text-sp-text",
                  interactionDisabled && "opacity-55 cursor-not-allowed"
                )}
              >
                <MessageSquarePlus className="h-4 w-4 shrink-0" />
                <span>{t("agent.question.otherOption")}</span>
              </button>
            )}
          </div>
        )}

        {isStructuredSubmitMode && currentDraft.customActive && (
          <div className="flex items-center gap-2 pt-0.5">
            <input
              type="text"
              autoFocus
              data-testid={`agent-question-${safeQuestionIdx}-custom-input`}
              value={currentDraft.customText}
              disabled={interactionDisabled}
              onChange={(e) => handleCustomTextChange(currentQuestion.id, e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  if (isMultiQuestion && !isLastQuestion) {
                    goToQuestion(safeQuestionIdx + 1, true);
                  } else if (currentAnswers.length > 0) {
                    handleSubmitStructured();
                  }
                }
              }}
              placeholder={t("agent.question.customPlaceholder")}
              className="flex-1 min-w-0 rounded-lg border border-sp-line bg-sp-canvas px-3 py-1.5 text-xs text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none select-text"
            />
            {!isMultiQuestion && !currentIsMulti && (
              <button
                type="button"
                disabled={interactionDisabled || currentAnswers.length === 0}
                onClick={handleSubmitStructured}
                className="inline-flex items-center gap-1 rounded-lg bg-sp-accent px-3 py-1.5 text-xs font-medium text-sp-canvas hover:opacity-95 disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed shrink-0 transition-opacity duration-fast"
              >
                <CornerDownLeft className="h-3.5 w-3.5 shrink-0" />
                <span>{t("agent.question.sendCustom")}</span>
              </button>
            )}
          </div>
        )}
      </div>

      {/* Compact 1-row footer action bar */}
      {showFooterBar && (
        <div className="flex items-center justify-between gap-2 px-4 py-2 border-t border-sp-line/70 bg-sp-surface/50">
          <span className="text-xs text-sp-text-muted select-none truncate">
            {currentQuestion.options.length > 0
              ? isMultiQuestion
                ? t("agent.question.keyboardHintMulti")
                : t("agent.question.keyboardHint")
              : ""}
          </span>
          <div className="flex items-center gap-2 shrink-0">
            {isMultiQuestion && !isFirstQuestion && (
              <button
                type="button"
                data-testid="agent-question-prev-btn"
                disabled={interactionDisabled}
                onClick={() => goToQuestion(safeQuestionIdx - 1, false)}
                className="inline-flex items-center gap-0.5 rounded-lg border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed transition-colors duration-fast"
              >
                <ChevronLeft className="h-3.5 w-3.5 shrink-0" />
                <span>{t("agent.question.prevButton")}</span>
              </button>
            )}
            {isStructuredSubmitMode && onDismiss && (
              <button
                type="button"
                data-testid="agent-question-skip-btn"
                disabled={interactionDisabled}
                onClick={() => void onDismiss()}
                className="inline-flex items-center rounded-lg border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed transition-colors duration-fast"
              >
                {t("agent.question.skipButton")}
              </button>
            )}
            {showNextButton && (
              <button
                type="button"
                data-testid="agent-question-next-btn"
                disabled={interactionDisabled}
                onClick={() => goToQuestion(safeQuestionIdx + 1, true)}
                className="inline-flex items-center gap-0.5 rounded-lg bg-sp-accent px-3 py-1 text-xs font-semibold text-sp-canvas hover:opacity-95 disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed transition-opacity duration-fast"
              >
                <span>{t("agent.question.nextButton")}</span>
                <ChevronRight className="h-3.5 w-3.5 shrink-0" />
              </button>
            )}
            {!onSubmitAnswers && currentIsMulti && (
              <button
                type="button"
                data-testid="agent-question-submit-multi"
                disabled={interactionDisabled || effectiveMulti.length === 0}
                onClick={handleConfirmLegacyMulti}
                className="inline-flex items-center gap-1 rounded-lg bg-sp-accent px-3 py-1 text-xs font-semibold text-sp-canvas hover:opacity-95 disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed transition-opacity duration-fast"
              >
                {t("agent.question.submitMultiCount", { count: effectiveMulti.length })}
              </button>
            )}
            {showSubmitAction && (
              <button
                type="button"
                data-testid="agent-question-submit-btn"
                disabled={interactionDisabled || answeredCount === 0}
                onClick={handleSubmitStructured}
                className="inline-flex items-center gap-1 rounded-lg bg-sp-accent px-3 py-1 text-xs font-semibold text-sp-canvas hover:opacity-95 disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed transition-opacity duration-fast"
              >
                {submitting
                  ? t("agent.question.submitting")
                  : isMultiQuestion
                    ? t("agent.question.submitProgressButton", {
                        answered: answeredCount,
                        total: totalQuestions,
                      })
                    : t("agent.question.submitButton")}
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
