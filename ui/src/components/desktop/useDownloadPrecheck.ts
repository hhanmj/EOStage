import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  BatchSelectionPredicate,
  ExistingDownloadCheckItem,
  ExistingDownloadMatch,
  ExistingDownloadPrecheckOptions,
  ExistingDownloadPrecheckResult,
} from "@/shell/api/types";

export type CheckExistingDownloadedScenesFn = (
  items: ExistingDownloadCheckItem[],
  targetDir: string | null,
  options?: ExistingDownloadPrecheckOptions,
) => Promise<ExistingDownloadPrecheckResult>;

export interface UseDownloadPrecheckParams {
  activeConfirmTrigger: unknown;
  activeConfirmIds: readonly string[] | null;
  activeConfirmPrefill: string;
  activeConfirmBatchId: string | null;
  activeConfirmAllMatching: boolean;
  isFixtureMode: boolean;
  buildCheckItems: (ids: readonly string[]) => ExistingDownloadCheckItem[];
  checkExisting: CheckExistingDownloadedScenesFn;
}

export function useDownloadPrecheck({
  activeConfirmTrigger,
  activeConfirmIds,
  activeConfirmPrefill,
  activeConfirmBatchId,
  activeConfirmAllMatching,
  isFixtureMode,
  buildCheckItems,
  checkExisting,
}: UseDownloadPrecheckParams) {
  const [precheckResult, setPrecheckResult] = useState<ExistingDownloadPrecheckResult | null>(null);
  const [precheckLoading, setPrecheckLoading] = useState(false);
  const [duplicatePolicy, setDuplicatePolicy] = useState<"skip" | "overwrite">("skip");
  const [targetOutputDir, setTargetOutputDir] = useState<string>(() =>
    activeConfirmIds ? activeConfirmPrefill || "" : "",
  );
  const [groupByTrackSubdir, setGroupByTrackSubdir] = useState<boolean>(false);
  const [selectedIdsOverride, setSelectedIdsOverride] = useState<readonly string[] | null>(null);
  const [predicateOverride, setPredicateOverride] = useState<BatchSelectionPredicate | null>(null);
  const effectiveConfirmIds = selectedIdsOverride ?? activeConfirmIds;

  const genRef = useRef(0);
  const lastCheckedTargetDirRef = useRef<string>("");
  const lastTriggerRef = useRef<unknown>(activeConfirmTrigger);
  const activeConfirmIdsRef = useRef(activeConfirmIds);
  activeConfirmIdsRef.current = activeConfirmIds;

  const duplicateMatches = useMemo<ExistingDownloadMatch[]>(
    () => precheckResult?.existing_scenes ?? [],
    [precheckResult],
  );

  useEffect(() => {
    if (!activeConfirmIdsRef.current) {
      genRef.current += 1;
      lastCheckedTargetDirRef.current = "";
      setPrecheckResult(null);
      setPrecheckLoading(false);
      setDuplicatePolicy("skip");
      setTargetOutputDir("");
      setGroupByTrackSubdir(false);
      setSelectedIdsOverride(null);
      setPredicateOverride(null);
      return;
    }
    setDuplicatePolicy("skip");
    setTargetOutputDir(activeConfirmPrefill || "");
    setGroupByTrackSubdir(false);
    setSelectedIdsOverride(null);
    setPredicateOverride(null);
  }, [activeConfirmTrigger, activeConfirmPrefill]);

  useEffect(() => {
    const triggerChanged = lastTriggerRef.current !== activeConfirmTrigger;
    lastTriggerRef.current = activeConfirmTrigger;
    if (!effectiveConfirmIds || isFixtureMode) return;
    let cancelled = false;
    const gen = ++genRef.current;
    // Do NOT fall back to activeConfirmPrefill when the user clears targetOutputDir.
    const effectiveDir = targetOutputDir.trim();
    if (!effectiveDir) {
      lastCheckedTargetDirRef.current = "";
      setPrecheckResult(null);
      setPrecheckLoading(false);
      return;
    }
    setPrecheckResult(null);
    setPrecheckLoading(true);
    const runScan = () => {
      if (cancelled || gen !== genRef.current) return;
      const checkItems = buildCheckItems(effectiveConfirmIds);
      if (!activeConfirmBatchId && !activeConfirmAllMatching && checkItems.length === 0) {
        lastCheckedTargetDirRef.current = effectiveDir;
        setPrecheckResult(null);
        setPrecheckLoading(false);
        return;
      }
      lastCheckedTargetDirRef.current = effectiveDir;
      checkExisting(checkItems, effectiveDir, {
        searchBatchId: activeConfirmBatchId,
        selectedIds: [...effectiveConfirmIds],
        allMatching: activeConfirmAllMatching,
        ...(groupByTrackSubdir ? { groupByTrackSubdir: true } : {}),
        ...(predicateOverride ? { predicate: predicateOverride } : {}),
      })
        .then((result) => {
          if (!cancelled && gen === genRef.current) {
            setPrecheckResult(result);
            setPrecheckLoading(false);
          }
        })
        .catch(() => {
          if (!cancelled && gen === genRef.current) {
            setPrecheckResult(null);
            setPrecheckLoading(false);
          }
        });
    };
    const isInitialPrefillScan = triggerChanged || effectiveDir === activeConfirmPrefill.trim();
    if (isInitialPrefillScan) {
      // For large 100+ scene batches, yield one task turn so the confirmation
      // dialog paints immediately with its lightweight precheck spinner before
      // constructing and serializing hundreds of precheck items.
      if (effectiveConfirmIds.length >= 100 || activeConfirmAllMatching) {
        const yieldTimer = setTimeout(runScan, 0);
        return () => {
          cancelled = true;
          clearTimeout(yieldTimer);
        };
      }
      runScan();
      return () => {
        cancelled = true;
      };
    }
    const timer = setTimeout(runScan, 160);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [
    activeConfirmTrigger,
    effectiveConfirmIds,
    activeConfirmPrefill,
    activeConfirmBatchId,
    activeConfirmAllMatching,
    targetOutputDir,
    groupByTrackSubdir,
    predicateOverride,
    isFixtureMode,
    buildCheckItems,
    checkExisting,
  ]);

  const resolveDownloadIdsAfterDuplicatePolicy = useCallback(
    async (
      candidateIds: string[],
      targetDir: string,
      snapshot?: {
        duplicatePolicy?: "skip" | "overwrite";
        precheckResult?: ExistingDownloadPrecheckResult | null;
        lastCheckedTargetDir?: string;
        batchId?: string | null;
        allMatching?: boolean;
        groupByTrackSubdir?: boolean;
        predicate?: BatchSelectionPredicate | null;
      },
    ): Promise<{ itemIds: string[]; skipIds: string[] }> => {
      const effectivePolicy = snapshot?.duplicatePolicy ?? duplicatePolicy;
      if (effectivePolicy !== "skip") {
        return { itemIds: candidateIds, skipIds: [] };
      }
      const effectivePrecheck =
        snapshot && "precheckResult" in snapshot ? snapshot.precheckResult ?? null : precheckResult;
      const effectiveLastDir = snapshot?.lastCheckedTargetDir ?? lastCheckedTargetDirRef.current;
      const effectiveBatchId =
        snapshot && "batchId" in snapshot ? snapshot.batchId ?? null : activeConfirmBatchId;
      const effectiveAllMatching = snapshot?.allMatching ?? activeConfirmAllMatching;
      const effectiveGroupByTrack = snapshot?.groupByTrackSubdir ?? groupByTrackSubdir;
      const effectivePredicate = snapshot && "predicate" in snapshot ? snapshot.predicate ?? null : predicateOverride;
      const trimmedTarget = targetDir.trim();
      const needsFreshScan =
        Boolean(trimmedTarget) &&
        (trimmedTarget !== effectiveLastDir || !effectivePrecheck) &&
        (candidateIds.length > 0 || Boolean(effectiveBatchId) || effectiveAllMatching) &&
        !isFixtureMode;
      // Only verified intact files (`complete_existing` / `existing_scenes`) may be skipped.
      // `corrupted_or_incomplete` files are never in `matchedIds` and are always re-downloaded.
      let matchedIds = new Set<string>(
        trimmedTarget === effectiveLastDir && effectivePrecheck
          ? (effectivePrecheck.complete_existing ?? effectivePrecheck.existing_scenes ?? []).map(
              (m) => m.scene_id,
            )
          : [],
      );
      if (needsFreshScan) {
        try {
          const recheckItems = buildCheckItems(candidateIds);
          const fresh = await checkExisting(recheckItems, trimmedTarget, {
            searchBatchId: effectiveBatchId,
            selectedIds: candidateIds,
            allMatching: effectiveAllMatching,
            ...(effectiveGroupByTrack ? { groupByTrackSubdir: true } : {}),
            ...(effectivePredicate ? { predicate: effectivePredicate } : {}),
          });
          matchedIds = new Set(
            (fresh.complete_existing.length > 0 ? fresh.complete_existing : fresh.existing_scenes).map(
              (m) => m.scene_id,
            ),
          );
        } catch {
          // Never fall back to a previous folder's matches if scanning the new targetDir fails.
          matchedIds = new Set();
        }
      }
      if (matchedIds.size === 0) {
        return { itemIds: candidateIds, skipIds: [] };
      }
      const skipIds = effectiveAllMatching
        ? Array.from(matchedIds)
        : candidateIds.filter((id) => matchedIds.has(id));
      const remaining = candidateIds.filter((id) => !matchedIds.has(id));
      return { itemIds: remaining, skipIds };
    },
    [
      duplicatePolicy,
      precheckResult,
      activeConfirmBatchId,
      activeConfirmAllMatching,
      groupByTrackSubdir,
      predicateOverride,
      isFixtureMode,
      buildCheckItems,
      checkExisting,
    ],
  );

  const getLastCheckedTargetDir = useCallback(() => lastCheckedTargetDirRef.current, []);

  return {
    precheckResult,
    precheckLoading,
    duplicateMatches,
    duplicatePolicy,
    setDuplicatePolicy,
    targetOutputDir,
    setTargetOutputDir,
    groupByTrackSubdir,
    setGroupByTrackSubdir,
    setSelectedIdsOverride,
    setPredicateOverride,
    getLastCheckedTargetDir,
    resolveDownloadIdsAfterDuplicatePolicy,
  };
}
