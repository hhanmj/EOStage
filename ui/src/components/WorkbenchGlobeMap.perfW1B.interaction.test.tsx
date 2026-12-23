import { createMapLibreRuntime } from "../test-utils/mapLibreRuntime";
import "../test-utils/setup-dom";
import React from "react";
import assert from "node:assert/strict";
import test from "node:test";
import { act, waitFor } from "@testing-library/react";
import { cleanup, render } from "../test-utils/render-harness";
import { WorkbenchGlobeMap } from "./WorkbenchGlobeMap";
import { buildGlobeLayers } from "../lib/spatial/globeLayers";
import { createSceneHoverStore } from "../lib/sceneHoverStore";
import type { SceneRow } from "../lib/bridge";

function buildSyntheticScenes(count: number): SceneRow[] {
  const rows: SceneRow[] = [];
  for (let i = 0; i < count; i += 1) {
    const lon = 100 + (i % 40) * 0.25;
    const lat = 25 + Math.floor(i / 40) * 0.2;
    rows.push({
      scene_id: `S1A_IW_SLC_${String(i).padStart(4, "0")}`,
      platform: "Sentinel-1A",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      orbit_direction: "ascending",
      acquisition_datetime: "2025-05-01T00:00:00Z",
      footprint_bbox: { west: lon, south: lat, east: lon + 0.2, north: lat + 0.15 },
    } as SceneRow);
  }
  return rows;
}

test("WorkbenchGlobeMap W1-B: 1,500 scenes hover/select/swipe use O(1) setFeatureState with zero globe-scenes setData", async () => {
  const { runtime, sources, layers: mapLayers, emit } = createMapLibreRuntime();
  const featureStateCalls: Array<{
    source: string;
    id: string | number;
    state: Record<string, unknown>;
  }> = [];
  let scenesSetDataCount = 0;
  let scenesPromoteId: unknown = null;
  let selectedOverlayFeatureCount = 0;

  // Instrument FakeMap to record addSource(promoteId), setData calls, and setFeatureState calls.
  const BaseMap = runtime.Map;
  class InstrumentedMap extends BaseMap {
    override addSource(id: string, spec: Record<string, unknown>) {
      super.addSource(id, spec);
      if (id === "globe-scenes") {
        scenesPromoteId = spec.promoteId;
        const src = this.getSource(id) as { setData: (d: unknown) => void };
        const origSetData = src.setData.bind(src);
        src.setData = (data: unknown) => {
          scenesSetDataCount += 1;
          origSetData(data);
        };
      } else if (id === "globe-selected") {
        const fc = spec.data as { features?: unknown[] } | undefined;
        selectedOverlayFeatureCount = fc?.features?.length ?? 0;
        const src = this.getSource(id) as { setData: (d: unknown) => void };
        const origSetData = src.setData.bind(src);
        src.setData = (data: unknown) => {
          const nextFc = data as { features?: unknown[] } | undefined;
          selectedOverlayFeatureCount = nextFc?.features?.length ?? 0;
          origSetData(data);
        };
      }
    }

    setFeatureState(
      target: { source: string; id: string | number },
      state: Record<string, unknown>,
    ) {
      featureStateCalls.push({ source: target.source, id: target.id, state });
    }

    removeFeatureState(target: { source: string; id?: string | number }) {
      removedFeatureStateSources.push(target.source);
    }
  }
  const removedFeatureStateSources: string[] = [];
  const instrumentedRuntime = { ...runtime, Map: InstrumentedMap };

  const scenes = buildSyntheticScenes(1_500);
  const layers = buildGlobeLayers({
    scenes,
    selectedSceneId: null,
    hoveredSceneId: null,
    aoiGeometry: null,
    aoiBbox: null,
    images: [],
    swipe: {
      enabled: true,
      leftLayer: { id: "left-layer", tileUrlTemplate: "https://example.com/a/{z}/{x}/{y}.png" } as never,
      rightLayer: { id: "right-layer", tileUrlTemplate: "https://example.com/b/{z}/{x}/{y}.png" } as never,
      positionPct: 50,
    },
  });
  const hoverStore = createSceneHoverStore();

  try {
    const { rerender } = render(
      <WorkbenchGlobeMap
        basemapKey="osm"
        layers={layers}
        selectedSceneId={null}
        hoverStore={hoverStore}
        swipePosition={50}
        loadRuntime={async () => instrumentedRuntime as never}
      />,
    );

    await waitFor(() => {
      assert.ok(sources.has("globe-scenes"));
    });

    // 1. globe-scenes uses promoteId: "sceneId" and feature-state paint expressions
    assert.equal(scenesPromoteId, "sceneId");
    const hoveredHaloLayer = mapLayers.get("globe-hovered-halo") as {
      paint?: Record<string, unknown>;
    };
    assert.ok(hoveredHaloLayer);
    assert.match(JSON.stringify(hoveredHaloLayer.paint), /"feature-state","hover"/);
    const outlineLayer = mapLayers.get("globe-scene-fill-outline") as {
      paint?: Record<string, unknown>;
    };
    assert.ok(outlineLayer);
    assert.match(JSON.stringify(outlineLayer.paint), /"feature-state","selected"/);

    // Extract real promoted sceneIds from layers.scenes (verifying 1,500 features are present)
    assert.equal(layers.scenes.features.length, 1_500);
    const promotedIds = layers.scenes.features.map(
      (f) => String((f.properties as { sceneId?: unknown } | null)?.sceneId ?? ""),
    );
    const targetSelectedId = promotedIds[777];
    assert.ok(targetSelectedId.length > 0);

    // Reset counters after initial mount
    scenesSetDataCount = 0;
    featureStateCalls.length = 0;

    // 2. Hover across 50 different scenes via hoverStore: ZERO setData calls on globe-scenes!
    act(() => {
      for (let i = 0; i < 50; i += 1) {
        hoverStore.setHoveredSceneId(promotedIds[i]);
      }
    });
    assert.equal(scenesSetDataCount, 0, "hovering across 50 scenes must trigger 0 setData calls");
    assert.ok(
      featureStateCalls.some((c) => c.id === promotedIds[49] && c.state.hover === true),
      "last hovered scene must receive feature-state hover=true",
    );
    assert.ok(
      featureStateCalls.some((c) => c.id === promotedIds[0] && c.state.hover === false),
      "previous hovered scene must be cleared with hover=false",
    );

    // 3. Select a scene: ZERO setData calls on globe-scenes, tiny 1-feature overlay updated!
    featureStateCalls.length = 0;
    rerender(
      <WorkbenchGlobeMap
        basemapKey="osm"
        layers={layers}
        selectedSceneId={targetSelectedId}
        hoverStore={hoverStore}
        swipePosition={50}
        loadRuntime={async () => instrumentedRuntime as never}
      />,
    );
    assert.equal(scenesSetDataCount, 0, "selecting a scene must trigger 0 setData calls on globe-scenes");
    assert.equal(selectedOverlayFeatureCount, 1, "globe-selected overlay must contain exactly 1 feature");
    assert.ok(
      featureStateCalls.some((c) => c.id === targetSelectedId && c.state.selected === true),
      "selected scene must receive feature-state selected=true",
    );

    // 4. Swipe position updates: ZERO setData calls on globe-scenes!
    for (const pct of [20, 35, 65, 80]) {
      rerender(
        <WorkbenchGlobeMap
          basemapKey="osm"
          layers={layers}
          selectedSceneId={targetSelectedId}
          hoverStore={hoverStore}
          swipePosition={pct}
          loadRuntime={async () => instrumentedRuntime as never}
        />,
      );
    }
    assert.equal(scenesSetDataCount, 0, "swipePosition updates must trigger 0 setData calls on globe-scenes");

    // 5. Re-apply selected & hover feature states cleanly after style.load / basemap reload
    featureStateCalls.length = 0;
    removedFeatureStateSources.length = 0;
    act(() => {
      emit("style.load");
    });
    await waitFor(() => {
      assert.ok(
        featureStateCalls.some((c) => c.id === targetSelectedId && c.state.selected === true),
        "selected feature-state must be re-applied after style.load",
      );
      assert.ok(
        featureStateCalls.some((c) => c.id === promotedIds[49] && c.state.hover === true),
        "hovered feature-state must be re-applied after style.load",
      );
    });

    // 6. P1-3 & P2-1 regression: scenes update calls removeFeatureState, and duplicate
    // sceneId features all appear in globe-selected overlay.
    removedFeatureStateSources.length = 0;
    const dupFeature = {
      ...layers.scenes.features[777],
      id: `${targetSelectedId}-dup`,
    };
    const updatedLayers = {
      ...layers,
      scenes: {
        type: "FeatureCollection" as const,
        features: [...layers.scenes.features, dupFeature],
      },
    };
    rerender(
      <WorkbenchGlobeMap
        basemapKey="osm"
        layers={updatedLayers}
        selectedSceneId={targetSelectedId}
        hoveredSceneId="stale-fallback-should-not-win"
        hoverStore={hoverStore}
        swipePosition={50}
        loadRuntime={async () => instrumentedRuntime as never}
      />,
    );
    await waitFor(() => {
      assert.ok(
        removedFeatureStateSources.includes("globe-scenes"),
        "syncAllLayers setData must call removeFeatureState on globe-scenes",
      );
      assert.equal(
        selectedOverlayFeatureCount,
        2,
        "multi-feature same-sceneId scenes must all appear in globe-selected overlay",
      );
    });

    // Clearing hoverStore must clear feature-state hover instead of falling back to stale hoveredSceneId prop.
    featureStateCalls.length = 0;
    act(() => {
      hoverStore.setHoveredSceneId(null);
    });
    assert.ok(
      featureStateCalls.some((c) => c.id === promotedIds[49] && c.state.hover === false),
      "clearing hoverStore must emit hover=false without falling back to stale prop",
    );
    assert.equal(
      featureStateCalls.some((c) => c.id === "stale-fallback-should-not-win" && c.state.hover === true),
      false,
      "stale hoveredSceneId prop must not override active hoverStore",
    );
  } finally {
    cleanup();
  }
});
