import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { DesktopTitlebar } from "../DesktopTitlebar";
import {
  resolveAgentTitlebarSceneCount,
  type AgentSessionWorkspaceState,
} from "@/shell/api/agentSessionWorkspace";
import type { SceneRow } from "@/lib/bridge";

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
        assert.equal(view.queryByTestId("titlebar-panel-toggle"), null);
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
    "2. DesktopWorkbench derives agentTitlebarSceneCount via resolveAgentTitlebarSceneCount and baselines sourceViewsRef",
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
        src.includes("agentKnownSourceViewsRef.current.length > 0"),
        "handleAgentSearchSettled must baseline against sourceViewsRef.current when agentKnownSourceViewsRef is empty"
      );
    }
  );
});
