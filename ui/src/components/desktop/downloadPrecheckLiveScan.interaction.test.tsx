import assert from "node:assert/strict";
import test from "node:test";

import { JSDOM } from "jsdom";
import React, { useCallback, useState } from "react";

import type {
  ExistingDownloadCheckItem,
  ExistingDownloadPrecheckOptions,
  ExistingDownloadPrecheckResult,
} from "../../shell/api/types";
import { useDownloadPrecheck, type CheckExistingDownloadedScenesFn } from "./useDownloadPrecheck";

const dom = new JSDOM("<!doctype html><html><body></body></html>", {
  url: "http://127.0.0.1/",
});
Object.assign(globalThis, {
  window: dom.window,
  document: dom.window.document,
  HTMLElement: dom.window.HTMLElement,
  Node: dom.window.Node,
  MutationObserver: dom.window.MutationObserver,
  getComputedStyle: dom.window.getComputedStyle,
  IS_REACT_ACT_ENVIRONMENT: true,
});
Object.defineProperty(globalThis, "navigator", {
  configurable: true,
  value: dom.window.navigator,
});

const { act, cleanup, fireEvent, render, screen, waitFor } = await import("@testing-library/react");
test.afterEach(() => cleanup());

function PrecheckHarness({
  initialIds,
  initialPrefill,
  batchId,
  allMatching = false,
  checkExisting,
}: {
  initialIds: string[] | null;
  initialPrefill: string;
  batchId: string | null;
  allMatching?: boolean;
  checkExisting: CheckExistingDownloadedScenesFn;
}) {
  const [triggerNonce, setTriggerNonce] = useState(1);
  const [ids, setIds] = useState<string[] | null>(initialIds);

  const buildCheckItems = useCallback(
    (sceneIds: readonly string[]): ExistingDownloadCheckItem[] =>
      sceneIds.map((id) => ({
        scene_id: id,
        file_name: `${id}.zip`,
      })),
    [],
  );

  const {
    precheckResult,
    precheckLoading,
    duplicatePolicy,
    setDuplicatePolicy,
    targetOutputDir,
    setTargetOutputDir,
    resolveDownloadIdsAfterDuplicatePolicy,
  } = useDownloadPrecheck({
    activeConfirmTrigger: ids ? triggerNonce : null,
    activeConfirmIds: ids,
    activeConfirmPrefill: initialPrefill,
    activeConfirmBatchId: batchId,
    activeConfirmAllMatching: allMatching,
    isFixtureMode: false,
    buildCheckItems,
    checkExisting,
  });

  const [resolvedText, setResolvedText] = useState("");

  return (
    <div>
      <div data-testid="loading">{String(precheckLoading)}</div>
      <div data-testid="dir">{targetOutputDir}</div>
      <div data-testid="policy">{duplicatePolicy}</div>
      <div data-testid="complete-count">{precheckResult?.complete_existing.length ?? 0}</div>
      <div data-testid="corrupted-count">{precheckResult?.corrupted_or_incomplete.length ?? 0}</div>
      <div data-testid="resolved">{resolvedText}</div>
      <button
        type="button"
        data-testid="switch-dir-b"
        onClick={() => setTargetOutputDir("F:/downloads/dir-b")}
      >
        Switch Dir B
      </button>
      <button
        type="button"
        data-testid="clear-dir"
        onClick={() => setTargetOutputDir("")}
      >
        Clear Dir
      </button>
      <button
        type="button"
        data-testid="set-overwrite"
        onClick={() => setDuplicatePolicy("overwrite")}
      >
        Overwrite
      </button>
      <button
        type="button"
        data-testid="reopen-next-day"
        onClick={() => {
          setIds((prev) => (prev ? [...prev] : null));
          setTriggerNonce((n) => n + 1);
        }}
      >
        Reopen Next Day
      </button>
      <button
        type="button"
        data-testid="resolve-skip"
        onClick={() => {
          void resolveDownloadIdsAfterDuplicatePolicy(ids ?? [], targetOutputDir).then((res) => {
            setResolvedText(`download=${res.itemIds.length};skip=${res.skipIds.length}`);
          });
        }}
      >
        Resolve
      </button>
    </div>
  );
}

test("cross-page 116-scene selection passes searchBatchId + full selection, refreshes on next-day re-click, and never skips corrupted files", async () => {
  const all117Ids = Array.from({ length: 117 }, (_, i) => `S1A_${String(i + 1).padStart(3, "0")}`);
  const calls: Array<{
    targetDir: string | null;
    options?: ExistingDownloadPrecheckOptions;
  }> = [];

  let scanRound = 0;
  const checkExisting: CheckExistingDownloadedScenesFn = async (_items, targetDir, options) => {
    scanRound += 1;
    calls.push({ targetDir, options });
    // Day 1: 115 complete, 1 corrupted; Day 2 (next-day re-click): 116 complete, 1 corrupted
    const completeCount = scanRound === 1 ? 115 : 116;
    const complete = all117Ids.slice(0, completeCount).map((id) => ({
      scene_id: id,
      file_name: `${id}.zip`,
      path: `${targetDir}/${id}.zip`,
      actual_bytes: 1024,
      expected_bytes: 1024,
    }));
    const corrupted = [
      {
        scene_id: all117Ids[116],
        file_name: `${all117Ids[116]}.zip`,
        path: `${targetDir}/${all117Ids[116]}.zip`,
        actual_bytes: 12,
        expected_bytes: 1024,
        reason_code: "truncated_zip" as const,
      },
    ];
    return {
      existing_count: complete.length,
      existing_scenes: complete.map((c) => ({
        scene_id: c.scene_id,
        path: c.path,
        size_bytes: c.actual_bytes,
      })),
      complete_existing: complete,
      corrupted_or_incomplete: corrupted,
    };
  };

  render(
    <PrecheckHarness
      initialIds={all117Ids}
      initialPrefill="F:/downloads/dir-a"
      batchId="batch-117"
      allMatching={true}
      checkExisting={checkExisting}
    />,
  );

  await waitFor(() => {
    assert.equal(screen.getByTestId("complete-count").textContent, "115");
    assert.equal(screen.getByTestId("corrupted-count").textContent, "1");
  });

  assert.equal(calls.length, 1);
  assert.equal(calls[0].options?.searchBatchId, "batch-117");
  assert.equal(calls[0].options?.selectedIds?.length, 117);
  assert.equal(calls[0].options?.allMatching, true);

  // Next-day re-click: must invoke a fresh real-time scan and pick up 116 complete
  fireEvent.click(screen.getByTestId("reopen-next-day"));
  await waitFor(() => {
    assert.equal(screen.getByTestId("complete-count").textContent, "116");
  });
  assert.equal(calls.length, 2);

  // Resolving skip policy skips ONLY the 116 intact files and keeps the 1 corrupted file for re-download
  fireEvent.click(screen.getByTestId("resolve-skip"));
  await waitFor(() => {
    assert.equal(screen.getByTestId("resolved").textContent, "download=1;skip=116");
  });
});

test("stale async precheck response from previous directory is discarded when switching target directory", async () => {
  let resolveDirA!: (value: ExistingDownloadPrecheckResult) => void;
  let resolveDirB!: (value: ExistingDownloadPrecheckResult) => void;

  const checkExisting: CheckExistingDownloadedScenesFn = (_items, targetDir) => {
    if (targetDir === "F:/downloads/dir-a") {
      return new Promise((resolve) => {
        resolveDirA = resolve;
      });
    }
    return new Promise((resolve) => {
      resolveDirB = resolve;
    });
  };

  render(
    <PrecheckHarness
      initialIds={["S1A_001", "S1A_002"]}
      initialPrefill="F:/downloads/dir-a"
      batchId="batch-switch"
      checkExisting={checkExisting}
    />,
  );

  // Switch to dir-b before dir-a finishes
  fireEvent.click(screen.getByTestId("switch-dir-b"));
  await waitFor(() => {
    assert.equal(screen.getByTestId("dir").textContent, "F:/downloads/dir-b");
    assert.ok(resolveDirB);
  });

  // Resolve dir-b first with 1 complete file
  await act(async () => {
    resolveDirB({
      existing_count: 1,
      existing_scenes: [{ scene_id: "S1A_001", path: "F:/downloads/dir-b/S1A_001.zip", size_bytes: 2048 }],
      complete_existing: [
        {
          scene_id: "S1A_001",
          file_name: "S1A_001.zip",
          path: "F:/downloads/dir-b/S1A_001.zip",
          actual_bytes: 2048,
        },
      ],
      corrupted_or_incomplete: [],
    });
  });

  await waitFor(() => {
    assert.equal(screen.getByTestId("complete-count").textContent, "1");
    assert.equal(screen.getByTestId("loading").textContent, "false");
  });

  // Now stale dir-a resolves with 2 complete files — MUST be discarded!
  await act(async () => {
    resolveDirA({
      existing_count: 2,
      existing_scenes: [
        { scene_id: "S1A_001", path: "F:/downloads/dir-a/S1A_001.zip", size_bytes: 2048 },
        { scene_id: "S1A_002", path: "F:/downloads/dir-a/S1A_002.zip", size_bytes: 2048 },
      ],
      complete_existing: [
        {
          scene_id: "S1A_001",
          file_name: "S1A_001.zip",
          path: "F:/downloads/dir-a/S1A_001.zip",
          actual_bytes: 2048,
        },
        {
          scene_id: "S1A_002",
          file_name: "S1A_002.zip",
          path: "F:/downloads/dir-a/S1A_002.zip",
          actual_bytes: 2048,
        },
      ],
      corrupted_or_incomplete: [],
    });
  });

  assert.equal(screen.getByTestId("complete-count").textContent, "1");
});

test("clearing targetOutputDir clears stale matches without scanning prefill, and overwrite keeps all items", async () => {
  const scannedDirs: Array<string | null> = [];
  const checkExisting: CheckExistingDownloadedScenesFn = async (_items, targetDir) => {
    scannedDirs.push(targetDir);
    return {
      existing_count: 1,
      existing_scenes: [{ scene_id: "S1A_001", path: `${targetDir}/S1A_001.zip`, size_bytes: 2048 }],
      complete_existing: [
        {
          scene_id: "S1A_001",
          file_name: "S1A_001.zip",
          path: `${targetDir}/S1A_001.zip`,
          actual_bytes: 2048,
        },
      ],
      corrupted_or_incomplete: [],
    };
  };

  render(
    <PrecheckHarness
      initialIds={["S1A_001", "S1A_002"]}
      initialPrefill="F:/downloads/prefill"
      batchId="batch-clear"
      checkExisting={checkExisting}
    />,
  );

  await waitFor(() => {
    assert.equal(screen.getByTestId("complete-count").textContent, "1");
  });
  assert.deepEqual(scannedDirs, ["F:/downloads/prefill"]);

  // Clearing the input must clear complete-count to 0 and NOT re-scan prefill
  fireEvent.click(screen.getByTestId("clear-dir"));
  await waitFor(() => {
    assert.equal(screen.getByTestId("dir").textContent, "");
    assert.equal(screen.getByTestId("complete-count").textContent, "0");
  });
  assert.deepEqual(scannedDirs, ["F:/downloads/prefill"]);

  // Switching to overwrite keeps all items without skipping
  fireEvent.click(screen.getByTestId("switch-dir-b"));
  await waitFor(() => {
    assert.equal(screen.getByTestId("complete-count").textContent, "1");
  });
  fireEvent.click(screen.getByTestId("set-overwrite"));
  fireEvent.click(screen.getByTestId("resolve-skip"));
  await waitFor(() => {
    assert.equal(screen.getByTestId("resolved").textContent, "download=2;skip=0");
  });
});
