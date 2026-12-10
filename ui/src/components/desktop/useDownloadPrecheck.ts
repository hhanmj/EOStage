import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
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

  const genRef = useRef(0);
  const lastCheckedTargetDirRef = useRef<string>("");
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
      return;
    }
    setDuplicatePolicy("skip");
    setTargetOutputDir(activeConfirmPrefill || "");
  }, [activeConfirmTrigger, activeConfirmPrefill]);

  useEffect(() => {
    if (!activeConfirmIds || isFixtureMode) return;
    let cancelled = false;
    const gen = ++genRef.current;
    const effectiveDir = (targetOutputDir || activeConfirmPrefill || "").trim();
    lastCheckedTargetDirRef.current = effectiveDir;
    const checkItems = buildCheckItems(activeConfirmIds);
    if (!activeConfirmBatchId && !activeConfirmAllMatching && checkItems.length === 0) {
      setPrecheckResult(null);
      setPrecheckLoading(false);
      return;
    }
    setPrecheckResult(null);
    setPrecheckLoading(true);
    checkExisting(checkItems, effectiveDir || null, {
      searchBatchId: activeConfirmBatchId,
      selectedIds: [...activeConfirmIds],
      allMatching: activeConfirmAllMatching,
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
    return () => {
      cancelled = true;
    };
  }, [
    activeConfirmTrigger,
    activeConfirmIds,
    activeConfirmPrefill,
    activeConfirmBatchId,
    activeConfirmAllMatching,
    targetOutputDir,
    isFixtureMode,
    buildCheckItems,
    checkExisting,
  ]);

  const resolveDownloadIdsAfterDuplicatePolicy = useCallback(
    async (candidateIds: string[], targetDir: string): Promise<{ itemIds: string[]; skipIds: string[] }> => {
      if (duplicatePolicy !== "skip") {
        return { itemIds: candidateIds, skipIds: [] };
      }
      // Only verified intact files (`complete_existing` / `existing_scenes`) may be skipped.
      // `corrupted_or_incomplete` files are never in `matchedIds` and are always re-downloaded.
      let matchedIds = new Set(
        (precheckResult?.complete_existing ?? precheckResult?.existing_scenes ?? []).map(
          (m) => m.scene_id,
        ),
      );
      const trimmedTarget = targetDir.trim();
      const needsFreshScan =
        Boolean(trimmedTarget) &&
        (trimmedTarget !== lastCheckedTargetDirRef.current || !precheckResult) &&
        (candidateIds.length > 0 || Boolean(activeConfirmBatchId) || activeConfirmAllMatching) &&
        !isFixtureMode;
      if (needsFreshScan) {
        try {
          const recheckItems = buildCheckItems(candidateIds);
          const fresh = await checkExisting(recheckItems, trimmedTarget, {
            searchBatchId: activeConfirmBatchId,
            selectedIds: candidateIds,
            allMatching: activeConfirmAllMatching,
          });
          matchedIds = new Set(
            (fresh.complete_existing.length > 0 ? fresh.complete_existing : fresh.existing_scenes).map(
              (m) => m.scene_id,
            ),
          );
        } catch {
          // fall back to latest checked complete matches
        }
      }
      if (matchedIds.size === 0) {
        return { itemIds: candidateIds, skipIds: [] };
      }
      const skipIds = activeConfirmAllMatching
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
      isFixtureMode,
      buildCheckItems,
      checkExisting,
    ],
  );

  return {
    precheckResult,
    precheckLoading,
    duplicateMatches,
    duplicatePolicy,
    setDuplicatePolicy,
    targetOutputDir,
    setTargetOutputDir,
    resolveDownloadIdsAfterDuplicatePolicy,
  };
}
