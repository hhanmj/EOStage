import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { I18nProvider } from "../../i18n";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import type { AgentSessionBatchEntry } from "@/shell/api/agentSessionWorkspace";
import type { SceneRow } from "@/shell/api/types";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";

if (typeof window !== "undefined") {
  Object.assign(window.HTMLElement.prototype, { scrollTo() {} });
  if (typeof window.requestAnimationFrame === "undefined") {
    window.requestAnimationFrame = (fn) => setTimeout(() => fn(Date.now()), 16) as any;
  }
  if (typeof window.cancelAnimationFrame === "undefined") {
    window.cancelAnimationFrame = (id) => clearTimeout(id as any);
  }
}

const scopedSource = (url: string) =>
  `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;

const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (
      specifier === "react-leaflet" ||
      specifier === "@/components/map/leafletBindings" ||
      specifier.includes("leafletBindings")
    ) {
      return {
        url: new URL("../../../tests/reactLeafletBoundaryStub.tsx", import.meta.url).href,
        shortCircuit: true,
      };
    }
    if (specifier === "leaflet") {
      return {
        url: new URL("../../../tests/leafletBoundaryStub.ts", import.meta.url).href,
        shortCircuit: true,
      };
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (
      url.endsWith("/DesktopAgentWorkbench.tsx") ||
      url.endsWith("/WorkbenchMap.tsx") ||
      url.endsWith("/reactLeafletBoundaryStub.tsx") ||
      url.endsWith("/leafletBoundaryStub.ts")
    ) {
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

const { DesktopAgentWorkbench } = await import("./DesktopAgentWorkbench");
hooks.deregister();

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
});

function makeAgentBridge(): DesktopAgentBridge {
  return {
    sessionsList: async () => [
      {
        session_id: "sess-map-frame",
        title: "地图框测试",
        created_at: "2026-10-01T00:00:00Z",
        updated_at: "2026-10-01T00:00:00Z",
        run_ids: [],
      },
    ],
    sessionsCreate: async () => ({
      session_id: "sess-map-frame",
      title: "地图框测试",
      created_at: "2026-10-01T00:00:00Z",
      updated_at: "2026-10-01T00:00:00Z",
      run_ids: [],
    }),
    runsList: async () => [],
    streamPoll: async () => ({ cursor: 0, events: [] }),
    sessionWork: async () => [],
    channelsGet: async () => [
      {
        id: "official",
        protocol: "openai_chat",
        base_url: "https://example.invalid",
        model: "glm-5.3-flash",
        models: [{ id: "glm-5.3-flash", label: "glm-5.3-flash", reasoning_modes: [] }],
        key_ready: true,
        is_default: true,
      },
    ],
    permissionModeGet: async () => ({
      effective: "auto_approve",
      session_override: null,
      global_default: "auto_approve",
    }),
    activityStatus: async () => ({
      busy: false,
      active_runs: 0,
      queued_tasks: 0,
      running_tasks: 0,
      pausing_tasks: 0,
    }),
  } as unknown as DesktopAgentBridge;
}

function makeScene(id: string, index: number, overrides: Partial<SceneRow> = {}): SceneRow {
  const day = String((index % 28) + 1).padStart(2, "0");
  return {
    scene_id: id,
    file_name: `${id}.zip`,
    product_key: `key-${id}`,
    acquisition_datetime: `2026-10-${day}T10:00:00Z`,
    platform: "Sentinel-1A",
    product_type: "SLC",
    orbit_direction: index % 2 === 0 ? "ASCENDING" : "DESCENDING",
    absolute_orbit: 50000 + index,
    relative_orbit: 42,
    path: 42,
    frame: 100,
    polarization: "VV VH",
    beam_mode: "IW",
    footprint_bbox: { ...HEFEI },
    footprint_geojson: null,
    file_size_remote: 1_500_000_000,
    has_url: true,
    ...overrides,
  } as unknown as SceneRow;
}

const HEFEI = { west: 117.0, south: 31.5, east: 117.6, north: 32.1, crs: "EPSG:4326" };

test("map frame: top bar shows 2D/3D switch, dataset chips and scene counts linked to the result list", async () => {
  clearTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...createWorkbenchTestDesktopShellBridge(),
    agent: makeAgentBridge(),
  });
  let selectedId: string | null = null;
  const s1Scenes = [makeScene("s1-a", 1), makeScene("s1-b", 2), makeScene("s1-c", 3)];
  const nisarScenes = [
    makeScene("nisar-a", 4, { platform: "NISAR", product_type: "RSLC" }),
    makeScene("nisar-b", 5, { platform: "NISAR", product_type: "RSLC" }),
  ];
  const batches: AgentSessionBatchEntry[] = [
    {
      batchId: "batch-s1",
      resourceId: "science.sentinel-1.standard.v1",
      revision: 1,
      scenes: s1Scenes,
      rowStates: new Map(),
      totalCount: 3,
      updatedAtMs: 1000,
    },
    {
      batchId: "batch-nisar",
      resourceId: "science.nisar.l.rslc.v1",
      revision: 1,
      scenes: nisarScenes,
      rowStates: new Map(),
      totalCount: 5,
      updatedAtMs: 2000,
    },
  ];
  const view = render(
    <I18nProvider>
      <DesktopAgentWorkbench
        openSessionId="sess-map-frame"
        panelOpen={true}
        workbenchAoi={HEFEI}
        aoiLabel="合肥试验区"
        sessionBatches={batches}
        scenes={[...s1Scenes, ...nisarScenes]}
        selectedSceneId={selectedId}
        onSelectScene={(id) => {
          selectedId = id;
        }}
        globeRuntimeLoader={async () => {
          throw new Error("globe runtime unavailable in test");
        }}
      />
    </I18nProvider>,
  );

  const bar = await waitFor(() => view.getByTestId("agent-map-frame-status"));
  assert.equal(bar.getAttribute("data-map-frame-view"), "2d");
  assert.equal(view.getByTestId("agent-map-frame-view-2d").getAttribute("aria-pressed"), "true");
  assert.equal(view.getByTestId("agent-map-frame-view-3d").getAttribute("aria-pressed"), "false");
  // Scene count reflects the selected dataset / combined view: 5 loaded, 8 total (3 + 5).
  assert.ok(view.getByTestId("agent-map-frame-scene-count").textContent?.includes("5/8"));

  // Dataset chips mirror the multi-batch collection; clicking one filters the map frame.
  const s1Chip = view.getByTestId("agent-map-frame-dataset-batch-s1");
  const nisarChip = view.getByTestId("agent-map-frame-dataset-batch-nisar");
  assert.ok(s1Chip.textContent?.includes("Sentinel-1"));
  assert.ok(nisarChip.textContent?.includes("NISAR"));
  assert.equal(view.getByTestId("agent-map-frame-dataset-all").getAttribute("aria-pressed"), "true");
  fireEvent.click(s1Chip);
  await waitFor(() =>
    assert.equal(view.getByTestId("agent-map-frame-dataset-batch-s1").getAttribute("aria-pressed"), "true"),
  );
  assert.ok(view.getByTestId("agent-map-frame-scene-count").textContent?.includes("3"));

  // The dataset pill in the context bar and the map frame title stay linked to the same collection.
  assert.ok(view.getByTestId("agent-context-batch-pill").textContent?.includes("3"));

  // Switch to 3D globe: the map frame reports 3d and mounts the globe container.
  fireEvent.click(view.getByTestId("agent-map-frame-view-3d"));
  await waitFor(() => assert.equal(view.getByTestId("agent-map-frame-status").getAttribute("data-map-frame-view"), "3d"));
  assert.equal(view.getByTestId("agent-map-frame-view-3d").getAttribute("aria-pressed"), "true");
  await waitFor(() => assert.ok(view.queryByTestId("workbench-globe-map") !== null));

  // Switching back to 2D restores the Leaflet frame.
  fireEvent.click(view.getByTestId("agent-map-frame-view-2d"));
  await waitFor(() => assert.equal(view.getByTestId("agent-map-frame-status").getAttribute("data-map-frame-view"), "2d"));
});