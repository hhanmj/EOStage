import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { DesktopTitlebar } from "../DesktopTitlebar";
import { AgentComposer } from "../AgentComposer";
import { AgentComposerEyebrow } from "./AgentComposerEyebrow";
import {
  buildDetachedWorkbenchHandoffPatch,
  cacheImportedAgentWorkbenchBatch,
  clearAgentSessionWorkspaceCache,
  getAgentSessionWorkspaceState,
  peekAgentSessionWorkspaceState,
  resolveAgentTitlebarSceneCount,
  setAgentSessionWorkspaceCacheState,
  setAgentSessionWorkspaceState,
  upsertAgentSessionBatch,
  type AgentSessionWorkspaceState,
} from "@/shell/api/agentSessionWorkspace";
import type { HandoffPreStateSnapshot } from "@/shell/api/workbenchAgentHandoff";
import {
  extractSearchResourceIdFromEvents,
  pickAgentSearchedView,
} from "@/shell/api/agentSearchViewSync";
import type { SceneRow, SourceView } from "@/lib/bridge";

function makeScene(id: string): SceneRow {
  return {
    scene_id: id,
    product_key: id,
    source_id: "copernicus.sentinel2.l2a.v1",
    acquisition_time: "2026-06-01T00:00:00Z",
    footprint_bbox: { west: 117.0, south: 31.5, east: 117.5, north: 32.0, crs: "EPSG:4326" },
    cloud_cover: 5,
    size_bytes: 1000,
    download_status: "ready",
  } as SceneRow;
}

test("Agent titlebar Map Panel badge isolates Agent session count from Map Workbench count", async (suite) => {
  await suite.test(
    "1. Map Workbench 250 scenes vs Agent 11 scenes -> titlebar badge shows 11; new chat shows 0; Map Workbench preserves 250",
    () => {
      const hefeiScenes = Array.from({ length: 11 }, (_, i) => makeScene(`s2-${i + 1}`));
      const sessAWorkspace: AgentSessionWorkspaceState = {
        sessionId: "sess-hefei-11",
        workingAoi: null,
        workingGeometry: null,
        aoiLabel: "Hefei",
        batchId: "batch-s2-11",
        resourceId: "copernicus.sentinel2.l2a.v1",
        scenes: hefeiScenes,
        batchTotalCount: 11,
        batches: [
          {
            batchId: "batch-s2-11",
            resourceId: "copernicus.sentinel2.l2a.v1",
            revision: 1,
            scenes: hefeiScenes,
            rowStates: new Map(),
            totalCount: 11,
            updatedAtMs: 1000,
          },
        ],
        activeBatchFilter: "all",
      };

      const sessBScenes = Array.from({ length: 5 }, (_, i) => makeScene(`s2-b-${i + 1}`));
      const sessBWorkspace: AgentSessionWorkspaceState = {
        sessionId: "sess-other-5",
        workingAoi: null,
        workingGeometry: null,
        aoiLabel: "Wuhan",
        batchId: "batch-s2-5",
        resourceId: "copernicus.sentinel2.l2a.v1",
        scenes: sessBScenes,
        batchTotalCount: 5,
        batches: [
          {
            batchId: "batch-s2-5",
            resourceId: "copernicus.sentinel2.l2a.v1",
            revision: 1,
            scenes: sessBScenes,
            rowStates: new Map(),
            totalCount: 5,
            updatedAtMs: 2000,
          },
        ],
        activeBatchFilter: "all",
      };

      function Harness() {
        const [route, setRoute] = useState<"workbench" | "agent">("agent");
        const [isIsolated, setIsIsolated] = useState(true);
        const [activeSessionId, setActiveSessionId] = useState<string | null>("sess-hefei-11");
        const [sessionWorkspace, setSessionWorkspace] = useState<AgentSessionWorkspaceState | null>(
          sessAWorkspace
        );
        // Map Workbench keeps its own 250-scene count completely separate.
        const [workbenchTotalCount] = useState(250);

        const agentSceneCount = resolveAgentTitlebarSceneCount({
          isIsolated,
          activeSessionId,
          sessionWorkspace,
          draftWorkspace: { workingAoi: null, scenes: [], batchTotalCount: 0 },
        });

        return (
          <div>
            <DesktopTitlebar
              activeRoute={route}
              panelToggle={
                route === "agent"
                  ? {
                      open: true,
                      onToggle: () => {},
                      sceneCount: agentSceneCount,
                    }
                  : undefined
              }
            />
            <div data-testid="workbench-count-probe">{workbenchTotalCount}</div>
            <button
              type="button"
              data-testid="btn-new-chat"
              onClick={() => {
                setIsIsolated(false);
                setActiveSessionId(null);
                setSessionWorkspace(null);
                setRoute("agent");
              }}
            >
              New Chat
            </button>
            <button
              type="button"
              data-testid="btn-switch-sess-b"
              onClick={() => {
                setIsIsolated(true);
                setActiveSessionId("sess-other-5");
                setSessionWorkspace(sessBWorkspace);
                setRoute("agent");
              }}
            >
              Switch B
            </button>
            <button
              type="button"
              data-testid="btn-switch-sess-unhydrated"
              onClick={() => {
                // Simulates switching to sess-c before async hydration updates sessionWorkspace
                setIsIsolated(true);
                setActiveSessionId("sess-unhydrated");
                setRoute("agent");
              }}
            >
              Switch Unhydrated
            </button>
            <button
              type="button"
              data-testid="btn-goto-workbench"
              onClick={() => setRoute("workbench")}
            >
              Workbench
            </button>
            <button
              type="button"
              data-testid="btn-goto-agent-a"
              onClick={() => {
                setIsIsolated(true);
                setActiveSessionId("sess-hefei-11");
                setSessionWorkspace(sessAWorkspace);
                setRoute("agent");
              }}
            >
              Agent A
            </button>
          </div>
        );
      }

      try {
        const view = render(<Harness />);
        const toggleBtn = view.getByTestId("titlebar-panel-toggle");
        assert.ok(toggleBtn.textContent?.includes("11"), "Agent view badge must show 11");
        assert.ok(!toggleBtn.textContent?.includes("250"), "Agent view badge must never leak 250");

        // Switch to another session with 5 results
        fireEvent.click(view.getByTestId("btn-switch-sess-b"));
        assert.ok(
          view.getByTestId("titlebar-panel-toggle").textContent?.includes("5"),
          "Switching session updates badge immediately to 5"
        );

        // Switch to an unhydrated session while previous sessionWorkspace is still in state
        fireEvent.click(view.getByTestId("btn-switch-sess-unhydrated"));
        assert.ok(
          !view.getByTestId("titlebar-panel-toggle").textContent?.includes("5") &&
            !view.getByTestId("titlebar-panel-toggle").textContent?.includes("250"),
          "Unhydrated session must not display stale count from previous session or workbench"
        );

        // Click "+ 新对话" (brand-new empty Agent conversation)
        fireEvent.click(view.getByTestId("btn-new-chat"));
        const newChatText = view.getByTestId("titlebar-panel-toggle").textContent ?? "";
        assert.ok(
          !newChatText.includes("11") && !newChatText.includes("5") && !newChatText.includes("250"),
          "New empty Agent conversation must show no stale count badge"
        );

        // Switch back to Map Workbench -> Map Workbench preserves its 250 count
        fireEvent.click(view.getByTestId("btn-goto-workbench"));
        assert.ok(view.queryByTestId("titlebar-panel-toggle") === null);
        assert.equal(view.getByTestId("workbench-count-probe").textContent, "250");

        // Switch back to Agent session A -> badge shows 11 again
        fireEvent.click(view.getByTestId("btn-goto-agent-a"));
        assert.ok(
          view.getByTestId("titlebar-panel-toggle").textContent?.includes("11"),
          "Returning to Agent session A restores 11"
        );
      } finally {
        cleanup();
      }
    }
  );

  await suite.test(
    "2. DesktopWorkbench removes unverified source_views fallback, baselines on SQLite views, and syncs sidebar session switch",
    () => {
      const src = readFileSync(
        fileURLToPath(new URL("../DesktopWorkbench.tsx", import.meta.url)),
        "utf8"
      );
      assert.ok(
        src.includes("resolveAgentTitlebarSceneCount({"),
        "DesktopWorkbench must compute agentTitlebarSceneCount via resolveAgentTitlebarSceneCount"
      );
      assert.ok(
        src.includes("agentWorkspaceForActiveSession?.batches"),
        "agentProjectedBatchCollection must read agentWorkspaceForActiveSession?.batches"
      );
      assert.ok(
        src.includes("agentKnownSourceViewsInitializedRef"),
        "DesktopWorkbench must track SQLite source_views baseline independently of cleared sourceViewsRef"
      );
      const searchStart = src.indexOf("const handleAgentSearchSettled = useCallback(");
      const searchEnd = src.indexOf("const handleAgentSessionBatchSettled = useCallback(", searchStart);
      const batchEnd = src.indexOf("const syncWorkingAoiFromStore = useCallback(", searchEnd);
      assert.ok(searchStart >= 0 && searchEnd > searchStart && batchEnd > searchEnd);
      const searchBody = src.slice(searchStart, searchEnd);
      const batchBody = src.slice(searchEnd, batchEnd);
      assert.equal(
        searchBody.includes("sourceViewsRef.current"),
        false,
        "handleAgentSearchSettled must never baseline against frontend-cleared sourceViewsRef.current"
      );
      assert.equal(
        searchBody.includes("nextViews.find((v) => v.resource_id === resourceId"),
        false,
        "handleAgentSearchSettled must not fall back to unverified global source_views by resourceId"
      );
      assert.equal(
        batchBody.includes("nextViews.find((v) => v.resource_id === info.resourceId"),
        false,
        "handleAgentSessionBatchSettled must not fall back to unverified global source_views by resourceId"
      );

      const navStart = src.indexOf("const handleOpenSessionFromNav = useCallback(");
      const navEnd = src.indexOf("const handleRailNavigate = useCallback(", navStart);
      const navBody = src.slice(navStart, navEnd);
      assert.ok(
        navBody.includes("setActiveAgentSessionId(sessionId)") &&
          navBody.includes("peekAgentSessionWorkspaceState(sessionId)"),
        "handleOpenSessionFromNav must update activeAgentSessionId and peek cached workspace synchronously"
      );
    }
  );

  await suite.test(
    "3. Major-1 regression: multi-step plan_card step binding and unchanged source_views never pick Map Workbench 250-scene batch",
    () => {
      // Multi-step plan_card: step 1 (S1, call-1) and step 2 (S2, call-2)
      const events = [
        {
          seq: 1,
          kind: "plan_card",
          payload: {
            run_id: "run-1",
            steps: [
              { call_id: "call-1", disclosure: { resource_id: "science.sentinel-1.standard.v1" } },
              { call_id: "call-2", disclosure: { resource_id: "science.sentinel-2.l2a.v1" } },
            ],
          },
        },
        {
          seq: 2,
          kind: "tool_round",
          payload: {
            run_id: "run-1",
            call_id: "call-1",
            tool_id: "search_progress",
            status: "done",
            result_count: 11,
          },
        },
      ] as any[];

      assert.equal(
        extractSearchResourceIdFromEvents(events, "call-1"),
        "science.sentinel-1.standard.v1",
        "extractSearchResourceIdFromEvents must bind to matching step call_id instead of overwriting with step 2"
      );

      // When prevViews === nextViews (e.g. workspace_sync already updated baseline, or select_scene fires),
      // pickAgentSearchedView must return null so Map Workbench's 250-scene S2 row is never picked.
      const views: SourceView[] = [
        {
          resource_id: "science.sentinel-2.l2a.v1",
          batch_id: "batch-manual-250",
          revision: 1,
          item_count: 250,
          searched_at: "2026-12-10T00:00:00Z",
        } as SourceView,
        {
          resource_id: "science.sentinel-1.standard.v1",
          batch_id: "batch-agent-11",
          revision: 1,
          item_count: 11,
          searched_at: "2026-12-10T00:01:00Z",
        } as SourceView,
      ];
      assert.equal(
        pickAgentSearchedView(views, views, "science.sentinel-2.l2a.v1"),
        null,
        "Unchanged source_views must never match Map Workbench's 250-scene batch"
      );
    }
  );

  await suite.test(
    "4. Major-2 regression: getAgentSessionWorkspaceState preserves concurrent hydration and never resurrects cleared batches",
    async () => {
      clearAgentSessionWorkspaceCache();
      const prevTauri = (window as any).__TAURI_INTERNALS__;
      let resolveRemote!: (val: unknown) => void;
      (window as any).__TAURI_INTERNALS__ = {
        invoke: (cmd: string) => {
          if (cmd === "agent_session_workspace_state") {
            return new Promise((resolve) => {
              resolveRemote = resolve;
            });
          }
          if (cmd === "agent_session_set_working_aoi") {
            return Promise.resolve({ cleared_event_seq: 10 });
          }
          return Promise.resolve(null);
        },
      };

      try {
        // Case A: Concurrent upsertAgentSessionBatch finishes while getAgentSessionWorkspaceState is in flight
        const sid = "sess-concurrent-hydrate";
        const inFlight = getAgentSessionWorkspaceState(sid);
        const hefeiScenes = Array.from({ length: 11 }, (_, i) => makeScene(`s2-${i + 1}`));
        await upsertAgentSessionBatch(sid, {
          batchId: "batch-s2-11",
          resourceId: "science.sentinel-2.l2a.v1",
          revision: 1,
          scenes: hefeiScenes,
          rowStates: new Map(),
          totalCount: 11,
          updatedAtMs: 1000,
        });
        resolveRemote({
          session_id: sid,
          working_aoi: null,
          batch_id: "batch-s2-11",
          resource_id: "science.sentinel-2.l2a.v1",
        });
        const settled = await inFlight;
        assert.equal(settled?.batches?.length, 1, "In-flight getAgentSessionWorkspaceState must preserve concurrent hydrated batches");
        assert.equal(settled?.batchTotalCount, 11, "Titlebar/session batchTotalCount must remain 11");

        // Case B: Clear AOI finishes while getAgentSessionWorkspaceState is in flight -> cleared batches stay cleared
        const sidClear = "sess-concurrent-clear";
        await upsertAgentSessionBatch(sidClear, {
          batchId: "batch-old-250",
          resourceId: "science.sentinel-1.standard.v1",
          revision: 1,
          scenes: [makeScene("old-1")],
          rowStates: new Map(),
          totalCount: 250,
          updatedAtMs: 1000,
        });
        const inFlightBeforeClear = getAgentSessionWorkspaceState(sidClear);
        await setAgentSessionWorkspaceState(sidClear, {
          workingAoi: null,
          workingGeometry: null,
          aoiLabel: "",
          batchId: null,
          resourceId: null,
          scenes: [],
          rowStates: new Map(),
          batchTotalCount: 0,
          selectedSceneId: null,
          batches: [],
          activeBatchFilter: "all",
        });
        resolveRemote({
          session_id: sidClear,
          working_aoi: null,
          batch_id: "batch-old-250",
          resource_id: "science.sentinel-1.standard.v1",
        });
        const afterClear = await inFlightBeforeClear;
        assert.equal(afterClear?.batches?.length ?? 0, 0, "Clear generation guard must prevent stale remote response from resurrecting cleared batches");
        assert.equal(peekAgentSessionWorkspaceState(sidClear)?.batchTotalCount ?? 0, 0);
      } finally {
        clearAgentSessionWorkspaceCache();
        if (prevTauri === undefined) {
          delete (window as any).__TAURI_INTERNALS__;
        } else {
          (window as any).__TAURI_INTERNALS__ = prevTauri;
        }
      }
    }
  );

  await suite.test(
    "5. Toggle ON/OFF uses cacheImportedAgentWorkbenchBatch + preState AOI restore so non-intersecting session scenes (11) survive",
    () => {
      const hefeiAoi = { west: 117.0, south: 31.5, east: 117.5, north: 32.0, crs: "EPSG:4326" as const };
      const wuhanAoi = { west: 114.0, south: 30.2, east: 114.6, north: 30.8, crs: "EPSG:4326" as const };
      const hefeiScenes = Array.from({ length: 11 }, (_, i) => makeScene(`s2-${i + 1}`));
      const wuhanScenes = Array.from({ length: 10 }, (_, i) => ({
        ...makeScene(`s1-${i + 1}`),
        source_id: "science.sentinel-1.standard.v1",
        footprint_bbox: wuhanAoi,
      }));

      const initialSessionWs: AgentSessionWorkspaceState = {
        sessionId: "sess-toggle-test",
        workingAoi: hefeiAoi,
        workingGeometry: null,
        aoiLabel: "合肥市",
        batchId: "batch-s2-11",
        resourceId: "science.sentinel-2.l2a.v1",
        scenes: hefeiScenes,
        batchTotalCount: 11,
        batches: [
          {
            batchId: "batch-s2-11",
            resourceId: "science.sentinel-2.l2a.v1",
            revision: 1,
            scenes: hefeiScenes,
            rowStates: new Map(),
            totalCount: 11,
            updatedAtMs: 1000,
          },
        ],
        activeBatchFilter: "all",
      };

      function ToggleHarness() {
        const [manualTotalCount] = useState(250);
        const [hasHandoff, setHasHandoff] = useState(false);
        const [preState, setPreState] = useState<HandoffPreStateSnapshot | null>(null);
        const [sessionWs, setSessionWs] = useState<AgentSessionWorkspaceState>(initialSessionWs);
        const [input, setInput] = useState("");

        const titlebarCount = resolveAgentTitlebarSceneCount({
          isIsolated: true,
          activeSessionId: "sess-toggle-test",
          sessionWorkspace: sessionWs,
          draftWorkspace: { workingAoi: null, scenes: [], batchTotalCount: 0 },
        });

        const handleCancel = () => {
          const detachPatch = buildDetachedWorkbenchHandoffPatch(
            sessionWs,
            "batch-imported-250",
            preState
          );
          const next = setAgentSessionWorkspaceCacheState("sess-toggle-test", detachPatch);
          setSessionWs(next);
          setPreState(null);
          setHasHandoff(false);
        };

        const handleToggle = () => {
          if (hasHandoff) {
            handleCancel();
            return;
          }
          setPreState({
            workingAoi: sessionWs.workingAoi,
            workingGeometry: sessionWs.workingGeometry,
            aoiLabel: sessionWs.aoiLabel,
            activeBatchFilter: sessionWs.activeBatchFilter,
          });
          // Exercise production cacheImportedAgentWorkbenchBatch directly (without options.batches)
          const next = cacheImportedAgentWorkbenchBatch(
            {
              batchId: "batch-imported-250",
              totalCount: manualTotalCount,
              loadedCount: wuhanScenes.length,
              state: {
                sessionId: "sess-toggle-test",
                workingAoi: wuhanAoi,
                workingGeometry: null,
                aoiLabel: "武汉市",
                batchId: "batch-imported-250",
                resourceId: "science.sentinel-1.standard.v1",
              },
            },
            {
              scenes: wuhanScenes,
              rowStates: new Map(),
              selectedSceneId: null,
              activeBatchFilter: "all",
            }
          );
          setSessionWs(next);
          setHasHandoff(true);
        };

        return (
          <div>
            <DesktopTitlebar
              activeRoute="agent"
              aoiSummary={sessionWs.aoiLabel || null}
              onOpenAoiModal={() => {}}
              panelToggle={{ open: true, onToggle: () => {}, sceneCount: titlebarCount }}
            />
            <AgentComposer
              value={input}
              onInputChange={setInput}
              onSubmit={() => {}}
              channels={[]}
              channelReadiness={{ ready: true, reason: null } as any}
              eyebrow={
                hasHandoff ? (
                  <AgentComposerEyebrow
                    hasBoundAoi={Boolean(sessionWs.workingAoi)}
                    aoiLabel={sessionWs.aoiLabel}
                    sourceLabel="Sentinel-1"
                    scenesCount={titlebarCount}
                    checkedCount={0}
                    queuedMessages={[]}
                    workbenchHandoff={{
                      label: "工作台检索 · Sentinel-1 · 250 景",
                      onDismiss: handleCancel,
                      onOpenMap: () => {},
                    }}
                  />
                ) : null
              }
              hasWorkbenchHandoff={hasHandoff}
              manualWorkbenchHandoff={{
                hasResults: true,
                sourceId: "science.sentinel-1.standard.v1",
                sourceLabel: "Sentinel-1",
                loadedCount: 10,
                totalCount: manualTotalCount,
                selectedCount: 0,
              }}
              onPullFromManualWorkbench={handleToggle}
            />
            <div data-testid="manual-workbench-total">{manualTotalCount}</div>
          </div>
        );
      }

      try {
        clearAgentSessionWorkspaceCache();
        setAgentSessionWorkspaceCacheState("sess-toggle-test", initialSessionWs);
        const view = render(<ToggleHarness />);
        const toggleBtn = view.getByTestId("btn-pull-workbench-handoff");

        assert.equal(toggleBtn.getAttribute("aria-pressed"), "false");
        assert.ok(view.getByTestId("titlebar-panel-toggle").textContent?.includes("11"));
        assert.ok(view.getByTestId("titlebar-aoi-pill").textContent?.includes("合肥市"));

        // Click once -> attaches workbench latest search (Wuhan 250) while preserving Hefei 11 in batches
        fireEvent.click(toggleBtn);
        assert.equal(toggleBtn.getAttribute("aria-pressed"), "true");
        assert.ok(view.getByTestId("titlebar-panel-toggle").textContent?.includes("250"));

        // Click toggle again -> cancels/detaches workbench reference, restoring Hefei AOI & 11 scenes
        fireEvent.click(toggleBtn);
        assert.equal(toggleBtn.getAttribute("aria-pressed"), "false");
        assert.ok(view.getByTestId("titlebar-panel-toggle").textContent?.includes("11"));
        assert.ok(view.getByTestId("titlebar-aoi-pill").textContent?.includes("合肥市"));
        assert.equal(view.getByTestId("manual-workbench-total").textContent, "250");

        // Major-2 regression: Toggle ON again, then click "×" on the unsent eyebrow chip -> detaches cleanly
        fireEvent.click(toggleBtn);
        assert.equal(toggleBtn.getAttribute("aria-pressed"), "true");
        const dismissChipBtn = view.getByTestId("btn-dismiss-workbench-handoff");
        fireEvent.click(dismissChipBtn);
        assert.equal(toggleBtn.getAttribute("aria-pressed"), "false");
        assert.ok(view.queryByTestId("btn-dismiss-workbench-handoff") === null);
        assert.ok(view.getByTestId("titlebar-panel-toggle").textContent?.includes("11"));
        assert.ok(view.getByTestId("titlebar-aoi-pill").textContent?.includes("合肥市"));
      } finally {
        clearAgentSessionWorkspaceCache();
        cleanup();
      }
    }
  );

  await suite.test(
    "6. DesktopAgentWorkbench routes unsent eyebrow chip × through onCancelWorkbenchHandoff",
    () => {
      const src = readFileSync(
        fileURLToPath(new URL("../DesktopAgentWorkbench.tsx", import.meta.url)),
        "utf8"
      );
      assert.ok(
        src.includes("onCancelWorkbenchHandoff?: (expectedSnapshotId?: string) => void"),
        "DesktopAgentWorkbenchProps must declare onCancelWorkbenchHandoff"
      );
      assert.ok(
        src.includes("onCancelWorkbenchHandoff(pendingWorkbenchHandoff.id)"),
        "Unsent composer eyebrow chip × must invoke onCancelWorkbenchHandoff"
      );
    }
  );

  await suite.test(
    "7. Codex P2 #2 regression: multi-batch session restores selected activeBatchFilter after Toggle ON -> Toggle OFF",
    () => {
      const s1Scenes = Array.from({ length: 4 }, (_, i) => ({
        ...makeScene(`s1-own-${i + 1}`),
        source_id: "science.sentinel-1.standard.v1",
      }));
      const s2Scenes = Array.from({ length: 7 }, (_, i) => makeScene(`s2-own-${i + 1}`));
      const manualScenes = Array.from({ length: 5 }, (_, i) => ({
        ...makeScene(`manual-${i + 1}`),
        source_id: "science.landsat.c2-l2.v1",
      }));

      const preState: HandoffPreStateSnapshot = {
        workingAoi: null,
        workingGeometry: null,
        aoiLabel: "",
        activeBatchFilter: "batch-s2-7",
      };

      const sessionAfterToggleOn: AgentSessionWorkspaceState = {
        sessionId: "sess-multibatch",
        workingAoi: null,
        workingGeometry: null,
        aoiLabel: "",
        batchId: "batch-imported-250",
        resourceId: "science.landsat.c2-l2.v1",
        scenes: [...s1Scenes, ...s2Scenes, ...manualScenes],
        batchTotalCount: 261,
        batches: [
          {
            batchId: "batch-s1-4",
            resourceId: "science.sentinel-1.standard.v1",
            revision: 1,
            scenes: s1Scenes,
            rowStates: new Map(),
            totalCount: 4,
            updatedAtMs: 1000,
          },
          {
            batchId: "batch-s2-7",
            resourceId: "science.sentinel-2.l2a.v1",
            revision: 1,
            scenes: s2Scenes,
            rowStates: new Map(),
            totalCount: 7,
            updatedAtMs: 1500,
          },
          {
            batchId: "batch-imported-250",
            resourceId: "science.landsat.c2-l2.v1",
            revision: 0,
            scenes: manualScenes,
            rowStates: new Map(),
            totalCount: 250,
            updatedAtMs: 2000,
          },
        ],
        // Toggle ON sets activeBatchFilter to "all"
        activeBatchFilter: "all",
      };

      const detachPatch = buildDetachedWorkbenchHandoffPatch(
        sessionAfterToggleOn,
        "batch-imported-250",
        preState
      );

      assert.equal(detachPatch.activeBatchFilter, "batch-s2-7");
      assert.equal(detachPatch.batchId, "batch-s2-7");
      assert.equal(detachPatch.batchTotalCount, 7);
      assert.equal(detachPatch.batches?.length, 2);
    }
  );
});
