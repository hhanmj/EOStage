import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider } from "../../i18n";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "@/test-utils/workbenchDesktopBridge";
import { emitLocalDesktopHostEvent } from "@/lib/desktopHostEvents";
import {
  getGeeLayerStoreSnapshot,
  resetGeeLayerStoreForTest,
  type GeeArtifactRecord,
} from "@/lib/geeCloudSuiteClient";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";

function artifact(artifactId: string): GeeArtifactRecord {
  return {
    artifact_id: artifactId,
    title: `Artifact ${artifactId}`,
    dataset_id: "COPERNICUS/S2_SR_HARMONIZED",
    operation: "index",
    bbox: [117.2, 31.8, 117.3, 31.9],
    tile_url_template: `/tiles/${artifactId}/{z}/{x}/{y}.png`,
    vis_min: -0.2,
    vis_max: 0.8,
    palette: ["#d73027", "#1a9850"],
    unit: "NDVI",
    stats: { mean: 0.4 },
    created_at: 1_750_000_000,
  };
}

function artifactRegisteredEvent(
  seq: number,
  sessionId: string,
  runId: string,
  artifactId: string,
) {
  return {
    seq,
    kind: "workspace_sync",
    payload: {
      run_id: runId,
      session_id: sessionId,
      action: "artifact_registered",
      artifact_id: artifactId,
      artifact_kind: "index",
      auto_focus: true,
      default_panel_tab: "map",
    },
  };
}

if (typeof window !== "undefined") {
  Object.assign(window.HTMLElement.prototype, { scrollTo() {} });
  if (typeof window.requestAnimationFrame === "undefined") {
    window.requestAnimationFrame = (fn) => setTimeout(() => fn(Date.now()), 16) as any;
  }
  if (typeof window.cancelAnimationFrame === "undefined") {
    window.cancelAnimationFrame = (id) => clearTimeout(id as any);
  }
}

let workbenchModule: Promise<typeof import("./DesktopAgentWorkbench")> | null = null;
async function loadDesktopAgentWorkbench() {
  if (!workbenchModule) {
    const scopedSource = (url: string) =>
      `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
    const hooks = registerHooks({
      resolve(specifier, context, nextResolve) {
        return nextResolve(specifier, context);
      },
      load(url, context, nextLoad) {
        if (url.endsWith("/DesktopAgentWorkbench.tsx") || url.endsWith("/WorkbenchMap.tsx")) {
          return {
            format: "module",
            shortCircuit: true,
            source: transformSync(scopedSource(url), {
              loader: url.endsWith(".ts") ? "ts" : "tsx",
              format: "esm",
              jsx: "automatic",
            }).code,
          };
        }
        return nextLoad(url, context);
      },
    });
    try {
      const mod = await import("./DesktopAgentWorkbench");
      workbenchModule = Promise.resolve(mod);
    } finally {
      hooks.deregister();
    }
  }
  return workbenchModule;
}

interface SessionScript {
  events: any[];
  live?: any[];
  running?: boolean;
}

function createRunningSessionBridge(
  scripts: Record<string, SessionScript>,
  options: {
    readSessionArtifact?: (
      sessionId: string,
      artifactId: string,
    ) => Promise<Record<string, unknown>>;
    sessionTruncate?: (
      sessionId: string,
      beforeSeq: number,
      restoreWorkspace?: boolean,
    ) => Promise<Record<string, unknown>>;
  } = {},
) {
  const artifacts = new Map<string, GeeArtifactRecord>();
  for (const script of Object.values(scripts)) {
    for (const ev of [...script.events, ...(script.live ?? [])]) {
      const artifactId = ev?.payload?.artifact_id;
      if (typeof artifactId === "string") {
        artifacts.set(artifactId, artifact(artifactId));
      }
    }
  }
  const liveSent = new Set<string>();
  const pollCalls: Array<[string, number]> = [];
  const base = createWorkbenchTestDesktopShellBridge();
  const agent = {
    channelsGet: async () => [],
    channelsModels: async () => [],
    channelsProbeDraft: async () => ({
      result: { ok: true, code: null, status: 200, model_count: 0 },
      models: [],
    }),
    channelsSave: async () => [],
    sessionsList: async () =>
      Object.keys(scripts).map((session_id) => ({
        session_id,
        title: session_id,
        created_at: "2026-11-19T00:00:00Z",
        updated_at: "2026-11-19T00:00:00Z",
        run_ids: [],
      })),
    sessionsCreate: async () => ({
      session_id: "sess-new",
      title: "hi",
      created_at: "2026-11-19T01:00:00Z",
      updated_at: "2026-11-19T01:00:00Z",
      run_ids: [],
    }),
    sessionsSend: async () => ({ run_id: "run-new", queued: false }),
    send: async () => "run-new",
    streamPoll: async (sessionId: string, cursor: number) => {
      pollCalls.push([sessionId, cursor]);
      const script = scripts[sessionId];
      if (!script) return { events: [], cursor };
      const maxSeq = script.events.reduce(
        (max, ev) => (typeof ev.seq === "number" && ev.seq > max ? ev.seq : max),
        0,
      );
      if (cursor === 0) {
        return { events: script.events, cursor: maxSeq };
      }
      if (script.live && script.live.length > 0 && !liveSent.has(sessionId) && cursor >= maxSeq) {
        liveSent.add(sessionId);
        const liveMax = script.live.reduce(
          (max, ev) => (typeof ev.seq === "number" && ev.seq > max ? ev.seq : max),
          cursor,
        );
        return { events: script.live, cursor: liveMax };
      }
      return { events: [], cursor };
    },
    runsList: async (sessionId: string) => {
      const script = scripts[sessionId];
      if (!script?.running) return [];
      return [
        {
          run_id: `run-${sessionId}`,
          session_id: sessionId,
          status: "running",
          started_at: "2026-11-19T02:00:00Z",
          ended_at: null,
          model_route: null,
        },
      ];
    },
    sessionWork: async () => [],
    permissionModeGet: async () => ({
      effective: "confirm_changes",
      session_override: null,
      global_default: "confirm_changes",
    }),
    sessionTruncate:
      options.sessionTruncate ??
      (async (sessionId: string, _beforeSeq: number, restoreWorkspace?: boolean) => ({
        session: {
          session_id: sessionId,
          title: sessionId,
          created_at: "2026-11-19T00:00:00Z",
          updated_at: "2026-11-19T00:00:00Z",
          run_ids: [],
        },
        cursor: 0,
        aoi_restored: restoreWorkspace ?? true,
        workspace_restored: restoreWorkspace ?? true,
        cancelled_task_ids: [],
      })),
    readSessionArtifact:
      options.readSessionArtifact ??
      (async (_sessionId: string, artifactId: string) => {
        const record = artifacts.get(artifactId);
        if (!record) throw new Error("GEE_ARTIFACT_NOT_FOUND");
        return record as unknown as Record<string, unknown>;
      }),
  } as unknown as DesktopAgentBridge;
  registerTestDesktopShellBridge({ ...base, agent });
  return { pollCalls };
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  resetGeeLayerStoreForTest();
});

test("high-seq → running low-seq session switch hydrates history and processes only seq > cursor live", async () => {
  resetGeeLayerStoreForTest();
  const { DesktopAgentWorkbench } = await loadDesktopAgentWorkbench();
  const { pollCalls } = createRunningSessionBridge({
    "sess-high": {
      events: [artifactRegisteredEvent(40, "sess-high", "run-high", "gee-art-high-40")],
    },
    "sess-low": {
      running: true,
      events: [
        { seq: 3, kind: "message", payload: { role: "user", run_id: "run-turn1", text: "开始分析" } },
        artifactRegisteredEvent(6, "sess-low", "run-turn1", "gee-art-low-6"),
        { seq: 10, kind: "message", payload: { role: "user", run_id: "run-sess-low", text: "继续当前轮" } },
      ],
      live: [artifactRegisteredEvent(13, "sess-low", "run-sess-low", "gee-art-live-13")],
    },
  });
  const panelOpenCalls: boolean[] = [];

  const view = render(
    <I18nProvider>
      <DesktopAgentWorkbench
        openSessionId="sess-high"
        onPanelOpenChange={(open) => panelOpenCalls.push(open)}
      />
    </I18nProvider>,
  );

  // First load a high-seq session (max seq 40) so its cursor would otherwise poison the switch.
  await waitFor(() =>
    assert.ok(
      getGeeLayerStoreSnapshot("agent:sess-high").layers.some(
        (layer) => layer.id === "gee-art-high-40",
      ),
    ),
  );
  assert.ok(pollCalls.some(([sid]) => sid === "sess-high"));

  // Switch to a running low-seq session (history seq 6, live seq 13).
  view.rerender(
    <I18nProvider>
      <DesktopAgentWorkbench
        openSessionId="sess-low"
        onPanelOpenChange={(open) => panelOpenCalls.push(open)}
      />
    </I18nProvider>,
  );

  await waitFor(() =>
    assert.ok(
      getGeeLayerStoreSnapshot("agent:sess-low").layers.some(
        (layer) => layer.id === "gee-art-low-6",
      ),
    ),
  );
  const hydratedLayer = getGeeLayerStoreSnapshot("agent:sess-low").layers.find(
    (layer) => layer.id === "gee-art-low-6",
  );
  assert.equal(hydratedLayer?.createdAtEventSeq, 6, "historical artifact keeps its originating seq");
  assert.equal(
    getGeeLayerStoreSnapshot("agent:sess-low").zoomTarget,
    null,
    "history replay must not autoZoom",
  );
  assert.equal(
    panelOpenCalls.filter(Boolean).length,
    0,
    "history replay must not force-open the map panel",
  );

  // Subsequent live events after the loaded cursor are still processed.
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 40));
    emitLocalDesktopHostEvent("agent:stream-event", { session_id: "sess-low" });
  });
  await waitFor(() =>
    assert.ok(
      getGeeLayerStoreSnapshot("agent:sess-low").layers.some(
        (layer) => layer.id === "gee-art-live-13" && layer.createdAtEventSeq === 13,
      ),
    ),
  );
});

test("zero-seq → multi-turn running session switch replays old turns silently without panel open or autoZoom", async () => {
  resetGeeLayerStoreForTest();
  const { DesktopAgentWorkbench } = await loadDesktopAgentWorkbench();
  createRunningSessionBridge({
    "sess-multi": {
      running: true,
      events: [
        artifactRegisteredEvent(4, "sess-multi", "run-turn1", "gee-art-turn1-4"),
        {
          seq: 5,
          kind: "workspace_sync",
          payload: {
            run_id: "run-turn1",
            session_id: "sess-multi",
            action: "open_panel",
            tab: "map",
          },
        },
        artifactRegisteredEvent(8, "sess-multi", "run-turn1", "gee-art-turn1-8"),
        { seq: 10, kind: "message", payload: { role: "user", run_id: "run-sess-multi", text: "当前运行轮" } },
      ],
    },
  });
  const panelOpenCalls: boolean[] = [];

  render(
    <I18nProvider>
      <DesktopAgentWorkbench
        openSessionId="sess-multi"
        onPanelOpenChange={(open) => panelOpenCalls.push(open)}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    const layers = getGeeLayerStoreSnapshot("agent:sess-multi").layers;
    assert.ok(layers.some((layer) => layer.id === "gee-art-turn1-4"));
    assert.ok(layers.some((layer) => layer.id === "gee-art-turn1-8"));
  });
  const layers = getGeeLayerStoreSnapshot("agent:sess-multi").layers;
  assert.equal(
    layers.find((layer) => layer.id === "gee-art-turn1-4")?.createdAtEventSeq,
    4,
  );
  assert.equal(
    layers.find((layer) => layer.id === "gee-art-turn1-8")?.createdAtEventSeq,
    8,
  );
  assert.equal(
    getGeeLayerStoreSnapshot("agent:sess-multi").zoomTarget,
    null,
    "multi-turn running history must not autoZoom old turns",
  );
  assert.equal(
    panelOpenCalls.filter(Boolean).length,
    0,
    "historical workspace_sync open_panel/artifact events must not replay as live",
  );
});

test("running current-turn plan/aoi events still auto-expand the split map and sync AOI", async () => {
  resetGeeLayerStoreForTest();
  const { DesktopAgentWorkbench } = await loadDesktopAgentWorkbench();
  createRunningSessionBridge({
    "sess-live": {
      running: true,
      events: [
        {
          seq: 1,
          kind: "plan_card",
          payload: {
            run_id: "run-sess-live",
            plan_id: "plan-live",
            plan_hash: "hash-live",
            max_tier: 1,
            auto_executed: true,
            steps: [
              { tool_id: "working_aoi_set", label_zh: "切换研究区", tier: 1, status: "done" },
              { tool_id: "search_start", label_zh: "检索数据", tier: 1, status: "running" },
            ],
          },
        },
        {
          seq: 2,
          kind: "progress_card",
          payload: {
            run_id: "run-sess-live",
            plan_id: "plan-live",
            step_index: 0,
            tool_id: "working_aoi_set",
            status: "done",
            code: null,
          },
        },
        {
          seq: 3,
          kind: "workspace_sync",
          payload: {
            run_id: "run-sess-live",
            action: "aoi_changed",
            display_name: "四川省",
            bbox: [97.35, 26.05, 108.54, 34.31],
          },
        },
      ],
    },
  });
  let aoiSyncedCount = 0;
  const view = render(
    <I18nProvider>
      <DesktopAgentWorkbench
        openSessionId="sess-live"
        onSyncWorkingAoi={async () => {
          aoiSyncedCount += 1;
        }}
      />
    </I18nProvider>,
  );
  await waitFor(() => assert.ok(view.getByTestId("agent-split-panel-header")));
  await waitFor(() => assert.ok(aoiSyncedCount >= 1, "working_aoi_set completion must sync AOI"));
  assert.ok(view.getByTestId("eo-plan-card"));
});

test("pending artifact hydration dropped when its turn is reverted before the read resolves", async () => {
  resetGeeLayerStoreForTest();
  const { DesktopAgentWorkbench } = await loadDesktopAgentWorkbench();
  let resolveArtifactRead: ((record: Record<string, unknown>) => void) | null = null;
  let readStartedResolve: (() => void) | null = null;
  const readStarted = new Promise<void>((resolve) => {
    readStartedResolve = resolve;
  });
  const truncateCalls: Array<{ sessionId: string; beforeSeq: number }> = [];

  createRunningSessionBridge(
    {
      "sess-late-revert": {
        events: [
          { seq: 1, kind: "message", payload: { role: "user", run_id: "run-turn1", text: "待回退消息" } },
          {
            seq: 2,
            kind: "conclusion",
            payload: { run_id: "run-turn1", text: "第一轮完成", claims: [] },
          },
          artifactRegisteredEvent(3, "sess-late-revert", "run-turn1", "gee-art-late-3"),
        ],
      },
    },
    {
      readSessionArtifact: async (_sid, artifactId) => {
        readStartedResolve?.();
        return await new Promise<Record<string, unknown>>((resolve) => {
          resolveArtifactRead = (record) => resolve(record ?? (artifact(artifactId) as unknown as Record<string, unknown>));
        });
      },
      sessionTruncate: async (sessionId, beforeSeq, restoreWorkspace) => {
        truncateCalls.push({ sessionId, beforeSeq });
        return {
          session: {
            session_id: sessionId,
            title: sessionId,
            created_at: "2026-11-19T00:00:00Z",
            updated_at: "2026-11-19T00:00:00Z",
            run_ids: [],
          },
          cursor: 0,
          aoi_restored: restoreWorkspace ?? true,
          workspace_restored: restoreWorkspace ?? true,
          cancelled_task_ids: [],
        };
      },
    },
  );

  const view = render(
    <I18nProvider>
      <DesktopAgentWorkbench openSessionId="sess-late-revert" />
    </I18nProvider>,
  );

  await readStarted;
  const revertBtn = await waitFor(() => view.getByTestId("btn-revert-turn"));
  fireEvent.click(revertBtn);
  const confirmBtn = await waitFor(() => view.getByTestId("btn-confirm-revert-action"));
  fireEvent.click(confirmBtn);
  await waitFor(() => assert.equal(truncateCalls.length, 1));

  // The artifact read finishes after the turn was already reverted: it must be dropped.
  await act(async () => {
    resolveArtifactRead?.(artifact("gee-art-late-3") as unknown as Record<string, unknown>);
    await new Promise((resolve) => setTimeout(resolve, 40));
  });
  assert.equal(
    getGeeLayerStoreSnapshot("agent:sess-late-revert").layers.length,
    0,
    "late artifact hydration for a reverted turn must not reinsert its layer",
  );
});