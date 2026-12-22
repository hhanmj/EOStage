import { useCallback, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  ExternalLink,
  FolderOpen,
  FolderOutput,
  Layers,
  Loader2,
  Play,
  ScanSearch,
  ShieldCheck,
  X,
} from "lucide-react";
import { useI18n } from "../../i18n";
import type { Locale } from "../../i18n/types";
import {
  pickDirectory,
  planApplicationLocalS1BurstSafe,
  reconstructApplicationLocalS1BurstSafe,
  revealLocalDirectory,
} from "../../lib/bridge";
import type {
  DesktopLocalBurstSafePlanReport,
  DesktopLocalBurstSafeReconstructReport,
} from "../../lib/desktopShellBridge";

type LocalBurstSafeCopy = {
  title: string;
  badge: string;
  safeNote: string;
  inputDirLabel: string;
  inputDirPlaceholder: string;
  chooseFolder: string;
  outputDirLabel: string;
  outputDirPlaceholder: string;
  clearOutputDir: string;
  scanButton: string;
  scanningButton: string;
  reconstructButton: string;
  reconstructingButton: string;
  openOutputDir: string;
  statPairs: string;
  statPlanned: string;
  statExisting: string;
  orphanTitle: string;
  planningErrorTitle: string;
  skippedTitle: string;
  openOutputFallbackError: string;
  esdOk: string;
  esdWarn: string;
  alreadyExistsTag: string;
  overwriteExistingLabel: string;
  overwriteExistingHint: string;
  noValidPairsHint: string;
  existingAdvisoryHint: string;
  rescanHint: string;
  resultTitle: string;
  createdCount: string;
  skippedCount: string;
  failedCount: string;
  elapsedLabel: string;
  burstsUnit: string;
  moreItems: string;
  inputRequiredError: string;
};

const COPY: Record<Locale, LocalBurstSafeCopy> = {
  "zh-CN": {
    title: "Burst 重构 .SAFE",
    badge: "S1 SLC",
    safeNote:
      "非破坏性重构：仅读取本地 Burst 文件，绝不修改或删除原始 .tiff / .xml 及 *.eostage-conflict-* 备份。",
    inputDirLabel: "本地 Burst 目录",
    inputDirPlaceholder: "选择包含 Sentinel-1 Burst 子目录或平铺 .tiff/.xml 的目录",
    chooseFolder: "选择目录",
    outputDirLabel: "输出目录（可选，默认与输入目录相同）",
    outputDirPlaceholder: "留空则输出到当前 Burst 目录",
    clearOutputDir: "清空自定义输出目录",
    scanButton: "扫描与规划",
    scanningButton: "正在扫描...",
    reconstructButton: "开始重构 .SAFE",
    reconstructingButton: "正在重构 .SAFE...",
    openOutputDir: "打开输出目录",
    statPairs: "Burst 对",
    statPlanned: "待构 .SAFE",
    statExisting: "已存在",
    orphanTitle: "发现不完整/孤立文件（已忽略，不影响有效分组）",
    planningErrorTitle: "部分分组规划告警",
    skippedTitle: "已跳过已存在的 .SAFE",
    openOutputFallbackError: "无法打开输出目录。",
    esdOk: "ESD 连续",
    esdWarn: "ESD 告警",
    alreadyExistsTag: "同源已存在",
    overwriteExistingLabel: "覆盖已存在的同名 .SAFE 目录",
    overwriteExistingHint: "默认关闭：跳过已存在目录，确保不会静默覆盖。",
    noValidPairsHint: "未在该目录发现可组装的 Sentinel-1 Burst (.tiff + .xml) 文件对。",
    existingAdvisoryHint:
      "输出目录中已有同源 .SAFE：未勾选覆盖时仍会尝试组装，只有目标名称完全一致时才会跳过并列入结果。",
    rescanHint: "目录已变更，请重新扫描以生成新的规划。",
    resultTitle: "重构完成",
    createdCount: "已生成",
    skippedCount: "已跳过",
    failedCount: "失败",
    elapsedLabel: "耗时",
    burstsUnit: "个 Burst",
    moreItems: "其余 {count} 项",
    inputRequiredError: "请先选择或输入本地 Burst 目录路径。",
  },
  en: {
    title: "Burst to .SAFE",
    badge: "S1 SLC",
    safeNote:
      "Non-destructive: reads local Burst files only and never modifies or deletes original .tiff/.xml files or *.eostage-conflict-* backups.",
    inputDirLabel: "Local Burst Directory",
    inputDirPlaceholder: "Choose folder with Sentinel-1 Burst subfolders or flat .tiff/.xml pairs",
    chooseFolder: "Browse",
    outputDirLabel: "Output Directory (optional, defaults to input folder)",
    outputDirPlaceholder: "Leave empty to write .SAFE folders next to input",
    clearOutputDir: "Clear custom output directory",
    scanButton: "Scan & Plan",
    scanningButton: "Scanning...",
    reconstructButton: "Reconstruct .SAFE",
    reconstructingButton: "Reconstructing .SAFE...",
    openOutputDir: "Open Output Folder",
    statPairs: "Burst Pairs",
    statPlanned: "Planned .SAFE",
    statExisting: "Existing",
    orphanTitle: "Incomplete / orphan files skipped (valid groups unaffected)",
    planningErrorTitle: "Group planning warnings",
    skippedTitle: "Skipped existing .SAFE",
    openOutputFallbackError: "Could not open the output folder.",
    esdOk: "ESD OK",
    esdWarn: "ESD Warn",
    alreadyExistsTag: "Same-ID exists",
    overwriteExistingLabel: "Overwrite existing .SAFE directories",
    overwriteExistingHint: "Off by default: skips existing intact .SAFE directories without silent overwrite.",
    noValidPairsHint: "No valid Sentinel-1 Burst (.tiff + .xml) pairs found in this directory.",
    existingAdvisoryHint:
      "A .SAFE with the same product identity already exists. Without overwrite, assembly still runs and only an exact target-name match is skipped and reported.",
    rescanHint: "Paths changed. Scan again to plan the current directories.",
    resultTitle: "Reconstruction Complete",
    createdCount: "Created",
    skippedCount: "Skipped",
    failedCount: "Failed",
    elapsedLabel: "Elapsed",
    burstsUnit: "bursts",
    moreItems: "+{count} more",
    inputRequiredError: "Select or enter a local Burst directory first.",
  },
  ja: {
    title: "Burst → .SAFE 再構築",
    badge: "S1 SLC",
    safeNote:
      "非破壊再構築：ローカルの Burst ファイルを読み取るのみで、元の .tiff / .xml や *.eostage-conflict-* バックアップは一切変更・削除しません。",
    inputDirLabel: "ローカル Burst フォルダ",
    inputDirPlaceholder: "Sentinel-1 Burst サブフォルダまたは .tiff/.xml があるフォルダを選択",
    chooseFolder: "選択",
    outputDirLabel: "出力フォルダ（任意・未指定時は入力と同じ）",
    outputDirPlaceholder: "空欄の場合は入力フォルダに .SAFE を生成",
    clearOutputDir: "カスタム出力先をクリア",
    scanButton: "スキャン・計画",
    scanningButton: "スキャン中...",
    reconstructButton: ".SAFE 再構築を開始",
    reconstructingButton: ".SAFE 再構築中...",
    openOutputDir: "出力フォルダを開く",
    statPairs: "Burst ペア",
    statPlanned: "予定 .SAFE",
    statExisting: "既存",
    orphanTitle: "不完全・単独ファイル（スキップ済み・有効グループには影響なし）",
    planningErrorTitle: "グループ計画の警告",
    skippedTitle: "既存 .SAFE のためスキップ",
    openOutputFallbackError: "出力フォルダを開けませんでした。",
    esdOk: "ESD 正常",
    esdWarn: "ESD 警告",
    alreadyExistsTag: "同系あり",
    overwriteExistingLabel: "既存の同名 .SAFE フォルダを上書きする",
    overwriteExistingHint: "既定はオフ：既存フォルダをスキップし、無断上書きを防止します。",
    noValidPairsHint: "このフォルダ内に有効な Sentinel-1 Burst (.tiff + .xml) ペアが見つかりませんでした。",
    existingAdvisoryHint:
      "同じ識別子の .SAFE が既に存在します。上書きを無効のままでも再構築を実行し、完全一致する対象名のみをスキップして結果に表示します。",
    rescanHint: "フォルダが変更されました。現在のフォルダで再スキャンしてください。",
    resultTitle: "再構築完了",
    createdCount: "生成",
    skippedCount: "スキップ",
    failedCount: "失敗",
    elapsedLabel: "所要時間",
    burstsUnit: "バースト",
    moreItems: "他 {count} 件",
    inputRequiredError: "先にローカル Burst フォルダを選択または入力してください。",
  },
};

export function LocalBurstSafePanel() {
  const { locale } = useI18n();
  const C = COPY[locale] ?? COPY.en;

  const [inputDir, setInputDir] = useState("");
  const [outputDir, setOutputDir] = useState("");
  const [overwriteExisting, setOverwriteExisting] = useState(false);
  const [scanning, setScanning] = useState(false);
  const [reconstructing, setReconstructing] = useState(false);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [plan, setPlan] = useState<DesktopLocalBurstSafePlanReport | null>(null);
  const [result, setResult] = useState<DesktopLocalBurstSafeReconstructReport | null>(null);
  // The exact `(input, output)` pair the displayed plan was scanned for. Any
  // path edit invalidates the plan so `handleReconstruct` can never submit the
  // current inputs against a stale plan (e.g. overwrite consent granted for a
  // previous destination).
  const [scannedPair, setScannedPair] = useState<{ input: string; output: string } | null>(null);
  const [planStale, setPlanStale] = useState(false);

  const invalidatePlan = useCallback(() => {
    if (plan) setPlanStale(true);
    setPlan(null);
    setResult(null);
    setErrorMessage(null);
    setOverwriteExisting(false);
    setScannedPair(null);
  }, [plan]);

  const runScan = useCallback(
    async (targetInputDir: string, targetOutputDir: string) => {
      const trimmedInput = targetInputDir.trim();
      if (!trimmedInput) {
        setErrorMessage(C.inputRequiredError);
        return;
      }
      setScanning(true);
      setErrorMessage(null);
      setPlanStale(false);
      setResult(null);
      const trimmedOutput = targetOutputDir.trim();
      try {
        const response = await planApplicationLocalS1BurstSafe({
          input_dir: trimmedInput,
          output_dir: trimmedOutput || null,
        });
        if ("ok" in response && response.ok === false) {
          setPlan(null);
          setScannedPair(null);
          setErrorMessage(response.error);
          return;
        }
        setPlan(response as DesktopLocalBurstSafePlanReport);
        setScannedPair({ input: trimmedInput, output: trimmedOutput });
      } catch (err) {
        setPlan(null);
        setScannedPair(null);
        setErrorMessage(err instanceof Error ? err.message : String(err));
      } finally {
        setScanning(false);
      }
    },
    [C.inputRequiredError],
  );

  const handlePickInputDir = useCallback(async () => {
    const picked = await pickDirectory();
    if (!picked.ok || !picked.path) return;
    setOverwriteExisting(false);
    setResult(null);
    setInputDir(picked.path);
    await runScan(picked.path, outputDir);
  }, [outputDir, runScan]);

  const handlePickOutputDir = useCallback(async () => {
    const picked = await pickDirectory();
    if (!picked.ok || !picked.path) return;
    setOverwriteExisting(false);
    setResult(null);
    setOutputDir(picked.path);
    if (inputDir.trim()) {
      await runScan(inputDir, picked.path);
    } else {
      setPlan(null);
      setScannedPair(null);
    }
  }, [inputDir, runScan]);

  const handleReconstruct = useCallback(async () => {
    const trimmedInput = inputDir.trim();
    const trimmedOutput = outputDir.trim();
    if (!trimmedInput) {
      setErrorMessage(C.inputRequiredError);
      return;
    }
    // The plan must belong to the directories currently on screen; otherwise
    // the displayed collisions (and any overwrite consent) are stale.
    if (
      !plan ||
      !scannedPair ||
      scannedPair.input !== trimmedInput ||
      scannedPair.output !== trimmedOutput
    ) {
      invalidatePlan();
      setErrorMessage(C.rescanHint);
      return;
    }
    setReconstructing(true);
    setErrorMessage(null);
    try {
      const response = await reconstructApplicationLocalS1BurstSafe({
        input_dir: trimmedInput,
        output_dir: outputDir.trim() || null,
        overwrite_existing: overwriteExisting,
      });
      if ("ok" in response && response.ok === false) {
        setErrorMessage(response.error);
        return;
      }
      setResult(response as DesktopLocalBurstSafeReconstructReport);
    } catch (err) {
      setErrorMessage(err instanceof Error ? err.message : String(err));
    } finally {
      setReconstructing(false);
    }
  }, [
    C.inputRequiredError,
    C.rescanHint,
    inputDir,
    invalidatePlan,
    outputDir,
    overwriteExisting,
    plan,
    scannedPair,
  ]);

  const handleOpenOutputDir = useCallback(async () => {
    const target = result?.output_dir || plan?.output_dir || outputDir.trim() || inputDir.trim();
    if (!target) return;
    setErrorMessage(null);
    try {
      const res = await revealLocalDirectory(target);
      if (!res.ok) {
        setErrorMessage(res.error || C.openOutputFallbackError);
      }
    } catch (err) {
      setErrorMessage(err instanceof Error ? err.message : C.openOutputFallbackError);
    }
  }, [C.openOutputFallbackError, inputDir, outputDir, plan?.output_dir, result?.output_dir]);

  // `already_exists` is advisory: the planner can only match the same product
  // identity (the manifest CRC-16 is known after assembly), and the assembler
  // skips only an exact target-name collision. A same-prefix/different-CRC
  // sibling must therefore never hide the reconstruct button.
  const canReconstruct =
    !scanning && !reconstructing && plan !== null && scannedPair !== null && plan.groups.length > 0;

  return (
    <div
      data-testid="local-burst-safe-panel"
      className="bg-sp-surface rounded-sp-md ring-1 ring-sp-line shrink-0 overflow-hidden"
    >
      <div className="h-9 flex items-center justify-between gap-2 px-3 text-xs font-semibold text-sp-text border-b border-sp-line/60">
        <div className="flex items-center gap-2 min-w-0">
          <Layers className="h-3.5 w-3.5 text-sp-text-muted shrink-0" />
          <span className="truncate">{C.title}</span>
        </div>
        <span className="rounded-full bg-sp-surface-muted px-2 py-0.5 text-xs font-mono font-normal text-sp-text-secondary shrink-0">
          {C.badge}
        </span>
      </div>

      <div className="p-3 flex flex-col gap-3">
        {/* Explicit non-destructive notice */}
        <div
          data-testid="burst-safe-nondestructive-note"
          className="flex items-start gap-2 rounded-sp-sm bg-sp-surface-muted/70 px-2.5 py-2 text-xs leading-relaxed text-sp-text-secondary ring-1 ring-sp-line/70"
        >
          <ShieldCheck className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-400 shrink-0 mt-0.5" />
          <span>{C.safeNote}</span>
        </div>

        {/* 1. Local Burst input directory */}
        <div className="flex flex-col gap-1">
          <label
            htmlFor="burst-safe-input-dir"
            className="text-xs text-sp-text-secondary font-medium"
          >
            {C.inputDirLabel}
          </label>
          <div className="flex gap-1.5">
            <input
              id="burst-safe-input-dir"
              data-testid="burst-safe-input-dir"
              type="text"
              placeholder={C.inputDirPlaceholder}
              value={inputDir}
              onChange={(e) => {
                setInputDir(e.target.value);
                invalidatePlan();
              }}
              className="h-8 flex-1 min-w-0 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs text-sp-text placeholder:text-sp-text-disabled outline-none focus:border-sp-text-muted"
            />
            <button
              type="button"
              data-testid="burst-safe-pick-input-btn"
              onClick={handlePickInputDir}
              disabled={scanning || reconstructing}
              className="h-8 shrink-0 inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-2.5 text-xs font-medium text-sp-text hover:bg-sp-hover disabled:opacity-50 transition-colors cursor-pointer"
            >
              <FolderOpen className="h-3.5 w-3.5 shrink-0" />
              <span>{C.chooseFolder}</span>
            </button>
          </div>
        </div>

        {/* 2. Optional output directory */}
        <div className="flex flex-col gap-1">
          <label
            htmlFor="burst-safe-output-dir"
            className="text-xs text-sp-text-secondary font-medium"
          >
            {C.outputDirLabel}
          </label>
          <div className="flex gap-1.5">
            <input
              id="burst-safe-output-dir"
              data-testid="burst-safe-output-dir"
              type="text"
              placeholder={C.outputDirPlaceholder}
              value={outputDir}
              onChange={(e) => {
                setOutputDir(e.target.value);
                invalidatePlan();
              }}
              className="h-8 flex-1 min-w-0 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs text-sp-text placeholder:text-sp-text-disabled outline-none focus:border-sp-text-muted"
            />
            {outputDir.trim() ? (
              <button
                type="button"
                data-testid="burst-safe-clear-output-btn"
                aria-label={C.clearOutputDir}
                title={C.clearOutputDir}
                onClick={() => {
                  setOutputDir("");
                  invalidatePlan();
                }}
                disabled={scanning || reconstructing}
                className="h-8 w-8 shrink-0 inline-flex items-center justify-center rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text-muted hover:text-sp-text hover:bg-sp-hover disabled:opacity-50 cursor-pointer"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            ) : null}
            <button
              type="button"
              data-testid="burst-safe-pick-output-btn"
              onClick={handlePickOutputDir}
              disabled={scanning || reconstructing}
              className="h-8 shrink-0 inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-2.5 text-xs font-medium text-sp-text hover:bg-sp-hover disabled:opacity-50 transition-colors cursor-pointer"
            >
              <FolderOutput className="h-3.5 w-3.5 shrink-0" />
              <span>{C.chooseFolder}</span>
            </button>
          </div>
        </div>

        {/* Scan button */}
        <button
          type="button"
          data-testid="burst-safe-scan-btn"
          onClick={() => void runScan(inputDir, outputDir)}
          disabled={scanning || reconstructing || !inputDir.trim()}
          className="h-8 w-full inline-flex items-center justify-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-3 text-xs font-semibold text-sp-text hover:bg-sp-hover disabled:opacity-50 disabled:cursor-not-allowed transition-colors cursor-pointer"
        >
          {scanning ? (
            <Loader2 className="h-3.5 w-3.5 animate-spin shrink-0" />
          ) : (
            <ScanSearch className="h-3.5 w-3.5 shrink-0" />
          )}
          <span>{scanning ? C.scanningButton : C.scanButton}</span>
        </button>

        {/* Error banner */}
        {errorMessage && (
          <div
            data-testid="burst-safe-error"
            className="flex items-start gap-1.5 rounded-sp-sm bg-sp-danger-bg px-2.5 py-2 text-xs text-sp-danger-text ring-1 ring-sp-danger-text/20 break-words"
          >
            <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
            <span>{errorMessage}</span>
          </div>
        )}

        {/* Stale plan notice: a path edit dropped the plan and its overwrite consent */}
        {planStale && plan === null && (
          <div
            data-testid="burst-safe-rescan-hint"
            className="flex items-start gap-1.5 rounded-sp-sm bg-amber-500/10 px-2.5 py-2 text-xs text-amber-700 dark:text-amber-300 ring-1 ring-amber-500/25"
          >
            <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
            <span>{C.rescanHint}</span>
          </div>
        )}

        {/* Plan summary */}
        {plan && (
          <div
            data-testid="burst-safe-plan-summary"
            className="flex flex-col gap-2.5 rounded-sp-sm bg-sp-surface-muted/40 p-2.5 ring-1 ring-sp-line"
          >
            <div className="grid grid-cols-3 gap-1.5 text-center">
              <div className="rounded-sp-sm bg-sp-surface px-2 py-1.5 ring-1 ring-sp-line/70">
                <div className="font-mono text-sm font-semibold text-sp-text">
                  {plan.discovered_pair_count}
                </div>
                <div className="text-xs text-sp-text-muted">{C.statPairs}</div>
              </div>
              <div className="rounded-sp-sm bg-sp-surface px-2 py-1.5 ring-1 ring-sp-line/70">
                <div className="font-mono text-sm font-semibold text-sp-text">
                  {plan.planned_safe_count}
                </div>
                <div className="text-xs text-sp-text-muted">{C.statPlanned}</div>
              </div>
              <div className="rounded-sp-sm bg-sp-surface px-2 py-1.5 ring-1 ring-sp-line/70">
                <div className="font-mono text-sm font-semibold text-sp-text">
                  {plan.existing_safe_count}
                </div>
                <div className="text-xs text-sp-text-muted">{C.statExisting}</div>
              </div>
            </div>

            {plan.orphan_files.length > 0 && (
              <div
                data-testid="burst-safe-orphan-warning"
                className="rounded-sp-sm bg-amber-500/10 px-2.5 py-2 text-xs text-amber-700 dark:text-amber-300 ring-1 ring-amber-500/25 flex flex-col gap-1"
              >
                <div className="flex items-center gap-1.5 font-medium">
                  <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                  <span>
                    {C.orphanTitle} (
                    {plan.orphan_files.length + (plan.orphan_files_truncated ?? 0)})
                  </span>
                </div>
                <ul className="pl-4 list-disc space-y-0.5 font-mono text-xs">
                  {plan.orphan_files.slice(0, 4).map((orphan) => (
                    <li key={orphan.path} className="truncate" title={`${orphan.path}: ${orphan.reason}`}>
                      {orphan.path.split(/[/\\]/).pop() || orphan.path}
                    </li>
                  ))}
                  {plan.orphan_files.length > 4 && (
                    <li>{C.moreItems.replace("{count}", String(plan.orphan_files.length - 4))}</li>
                  )}
                </ul>
              </div>
            )}

            {plan.planning_errors.length > 0 && (
              <div
                data-testid="burst-safe-planning-errors"
                className="rounded-sp-sm bg-sp-danger-bg px-2.5 py-2 text-xs text-sp-danger-text ring-1 ring-sp-danger-text/20 flex flex-col gap-1"
              >
                <div className="font-medium">{C.planningErrorTitle}</div>
                {plan.planning_errors.slice(0, 3).map((err, idx) => (
                  <div key={`${err.group_key}-${idx}`} className="break-words">
                    {err.group_key}: {err.error}
                  </div>
                ))}
              </div>
            )}

            {plan.groups.length === 0 ? (
              <div className="text-xs text-sp-text-muted px-1 py-1">{C.noValidPairsHint}</div>
            ) : (
              <div className="flex flex-col gap-1.5 max-h-52 overflow-y-auto pr-0.5">
                {plan.groups.map((group) => (
                  <div
                    key={group.group_key}
                    data-testid="burst-safe-group-item"
                    className="rounded-sp-sm bg-sp-surface px-2.5 py-2 ring-1 ring-sp-line/80 flex flex-col gap-1"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span
                        className="font-mono text-xs font-semibold text-sp-text truncate"
                        title={group.planned_safe_name}
                      >
                        {group.planned_safe_name}
                      </span>
                      <div className="flex items-center gap-1 shrink-0">
                        {group.already_exists && (
                          <span
                            data-testid="burst-safe-existing-badge"
                            title={C.existingAdvisoryHint}
                            className="rounded-full bg-amber-500/15 px-1.5 py-0.5 text-xs font-medium text-amber-700 dark:text-amber-300"
                          >
                            {C.alreadyExistsTag}
                          </span>
                        )}
                        <span
                          className={
                            group.esd_ok
                              ? "inline-flex items-center gap-0.5 rounded-full bg-emerald-500/15 px-1.5 py-0.5 text-xs font-medium text-emerald-700 dark:text-emerald-300"
                              : "inline-flex items-center gap-0.5 rounded-full bg-amber-500/15 px-1.5 py-0.5 text-xs font-medium text-amber-700 dark:text-amber-300"
                          }
                        >
                          {group.esd_ok ? (
                            <CheckCircle2 className="h-2.5 w-2.5" />
                          ) : (
                            <AlertTriangle className="h-2.5 w-2.5" />
                          )}
                          {group.esd_ok ? C.esdOk : C.esdWarn}
                        </span>
                      </div>
                    </div>
                    <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-sp-text-secondary font-mono">
                      <span>{group.acquisition_date}</span>
                      <span>{group.swaths.join("/")}</span>
                      <span>{group.polarizations.join("/")}</span>
                      <span>
                        {group.burst_count} {C.burstsUnit}
                      </span>
                    </div>
                  </div>
                ))}
              </div>
            )}

            {plan.existing_safe_count > 0 && (
              <label className="flex items-start gap-2 text-xs text-sp-text-secondary cursor-pointer select-none px-0.5">
                <input
                  type="checkbox"
                  data-testid="burst-safe-overwrite-checkbox"
                  checked={overwriteExisting}
                  onChange={(e) => setOverwriteExisting(e.target.checked)}
                  className="mt-0.5 rounded border-sp-line"
                />
                <span className="flex flex-col">
                  <span className="font-medium text-sp-text">{C.overwriteExistingLabel}</span>
                  <span className="text-xs text-sp-text-muted">{C.overwriteExistingHint}</span>
                </span>
              </label>
            )}

            {plan.existing_safe_count > 0 && !overwriteExisting && (
              <div
                data-testid="burst-safe-existing-advisory"
                className="text-xs text-amber-700 dark:text-amber-300 px-0.5"
              >
                {C.existingAdvisoryHint}
              </div>
            )}

            <button
              type="button"
              data-testid="burst-safe-reconstruct-btn"
              onClick={() => void handleReconstruct()}
              disabled={!canReconstruct}
              className="eo-tactile-primary h-8 w-full inline-flex items-center justify-center gap-1.5 rounded-[10px] bg-[#18181b] text-white dark:bg-white dark:text-[#18181b] text-xs font-semibold disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer"
            >
              {reconstructing ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin shrink-0" />
              ) : (
                <Play className="h-3.5 w-3.5 shrink-0" />
              )}
              <span>{reconstructing ? C.reconstructingButton : C.reconstructButton}</span>
            </button>
          </div>
        )}

        {/* Completion summary */}
        {result && (
          <div
            data-testid="burst-safe-result-summary"
            className="flex flex-col gap-2 rounded-sp-sm bg-emerald-500/10 p-2.5 ring-1 ring-emerald-500/25"
          >
            <div className="flex items-center justify-between gap-2 text-xs font-semibold text-emerald-800 dark:text-emerald-200">
              <div className="flex items-center gap-1.5">
                <CheckCircle2 className="h-4 w-4 shrink-0" />
                <span>{C.resultTitle}</span>
              </div>
              <span className="font-mono text-xs font-normal opacity-80">
                {C.elapsedLabel} {(result.elapsed_ms / 1000).toFixed(2)}s
              </span>
            </div>

            <div className="flex flex-wrap items-center gap-2 text-xs font-mono text-sp-text">
              <span>
                {C.createdCount}: {result.created_safe_dirs.length}
              </span>
              {result.skipped_existing.length > 0 && (
                <span>
                  {C.skippedCount}: {result.skipped_existing.length}
                </span>
              )}
              {result.failed_groups.length > 0 && (
                <span className="text-sp-danger-text">
                  {C.failedCount}: {result.failed_groups.length}
                </span>
              )}
            </div>

            {result.created_safe_dirs.length > 0 && (
              <div className="flex flex-col gap-1 max-h-36 overflow-y-auto">
                {result.created_safe_dirs.map((item) => (
                  <div
                    key={item.safe_dir}
                    className="rounded-sp-sm bg-sp-surface/90 px-2 py-1.5 text-xs ring-1 ring-sp-line/70 flex flex-col gap-0.5"
                  >
                    <div className="font-mono font-medium text-sp-text truncate" title={item.safe_name}>
                      {item.safe_name}
                    </div>
                    <div className="font-mono text-xs text-sp-text-muted truncate" title={item.safe_dir}>
                      {item.safe_dir}
                    </div>
                  </div>
                ))}
              </div>
            )}

            {result.failed_groups.length > 0 && (
              <div className="flex flex-col gap-1">
                {result.failed_groups.map((failed, idx) => (
                  <div
                    key={`${failed.group_key}-${idx}`}
                    className="rounded-sp-sm bg-sp-danger-bg px-2 py-1 text-xs text-sp-danger-text break-words"
                  >
                    {failed.group_key}: {failed.error}
                  </div>
                ))}
              </div>
            )}

            {result.skipped_existing.length > 0 && (
              <div
                data-testid="burst-safe-skipped-list"
                className="flex flex-col gap-1"
              >
                <div className="text-xs font-medium text-sp-text-secondary">
                  {C.skippedTitle} ({result.skipped_existing.length})
                </div>
                {result.skipped_existing.slice(0, 4).map((skipped, idx) => (
                  <div
                    key={`${skipped.safe_name}-${idx}`}
                    className="rounded-sp-sm bg-sp-surface/90 px-2 py-1 text-xs text-sp-text-secondary ring-1 ring-sp-line/70 break-words"
                  >
                    <div className="font-mono truncate" title={skipped.safe_name}>
                      {skipped.safe_name}
                    </div>
                    <div className="text-sp-text-muted">{skipped.reason}</div>
                  </div>
                ))}
                {result.skipped_existing.length > 4 && (
                  <div className="text-xs text-sp-text-muted">
                    {C.moreItems.replace("{count}", String(result.skipped_existing.length - 4))}
                  </div>
                )}
              </div>
            )}

            <button
              type="button"
              data-testid="burst-safe-open-output-btn"
              onClick={() => void handleOpenOutputDir()}
              className="h-8 w-full inline-flex items-center justify-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-3 text-xs font-semibold text-sp-text hover:bg-sp-hover transition-colors cursor-pointer"
            >
              <ExternalLink className="h-3.5 w-3.5 shrink-0" />
              <span>{C.openOutputDir}</span>
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
