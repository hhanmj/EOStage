import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  ANCHOR_ORDER_BOTTOM_UP,
  ANCHOR_RANK_MAP,
  GROUP_DISPLAY_ORDER_TOP_DOWN,
  ORIGIN_BADGE_I18N_KEYS,
  buildRenderPlanBottomUp,
  canReorderLayers,
  computeMovedByDeltaIds,
  computeReorderedIds,
  getAnchorRank,
  groupLayersForPanel,
  isDefaultSwipeEligible,
  resolveDefaultGroupAndAnchor,
  sortOrderedLayerIdsByStrata,
} from "../unifiedZOrder.ts";
import {
  LAYER_ORIGINS,
  UNIFIED_ANCHOR_AOI_TOP,
  UNIFIED_ANCHOR_BASEMAP,
  UNIFIED_ANCHOR_CATALOG_FOOTPRINTS,
  UNIFIED_ANCHOR_DECK_TOP,
  UNIFIED_ANCHOR_PLACE_LABELS,
  UNIFIED_ANCHOR_RASTER_BOTTOM,
  UNIFIED_ANCHOR_RASTER_TOP,
  UNIFIED_ANCHOR_SWIPE_CLIP,
  UNIFIED_ANCHOR_VECTOR_TOP,
  type LayerOrigin,
  type LayerRenderKind,
  type UnifiedMapLayer,
  type UnifiedWorkspaceSnapshot,
} from "../unifiedTypes.ts";
import {
  createDefaultGroupCollapsed,
  createDefaultGroupVisibility,
  createDefaultSwipeState,
} from "../unifiedPersistence.ts";

function makeLayer(
  id: string,
  origin: LayerOrigin,
  renderKind: LayerRenderKind,
  overrides: Partial<UnifiedMapLayer> = {},
): UnifiedMapLayer {
  const isPlaceLabels =
    overrides.payload?.renderKind === "xyz_tile" ? overrides.payload.isPlaceLabels : false;
  const { groupId, zSlot } = resolveDefaultGroupAndAnchor(origin, renderKind, { isPlaceLabels });
  return {
    id,
    workspaceId: "manual",
    origin,
    renderKind,
    groupId: overrides.groupId ?? groupId,
    zSlot: overrides.zSlot ?? zSlot,
    title: overrides.title ?? id,
    pinned: overrides.pinned ?? false,
    removable: overrides.removable ?? true,
    reorderable: overrides.reorderable ?? true,
    swipeEligible: overrides.swipeEligible ?? isDefaultSwipeEligible(origin, renderKind),
    hydrationStatus: overrides.hydrationStatus ?? "ready",
    style: {
      visible: true,
      opacity: 1,
      blendMode: "normal",
      ...(overrides.style ?? {}),
    },
    provenance: overrides.provenance ?? {},
    payload:
      overrides.payload ??
      (renderKind === "geojson_vector"
        ? { renderKind: "geojson_vector", data: { type: "FeatureCollection", features: [] } }
        : renderKind === "aoi_outline"
          ? { renderKind: "aoi_outline", geojson: null }
          : renderKind === "deck_overlay"
            ? { renderKind: "deck_overlay", deckLayerId: id, deckLayerType: "ScatterplotLayer", deckProps: {} }
            : renderKind === "hillshade_mdow"
              ? { renderKind: "hillshade_mdow", imageUrl: "/hillshade.png" }
              : renderKind === "terrain_dem"
                ? { renderKind: "terrain_dem", demUrlTemplate: "/dem/{z}/{x}/{y}.png" }
                : renderKind === "cog_image"
                  ? { renderKind: "cog_image", imageUrl: "/img.png", bounds: [116, 31, 117, 32] }
                  : { renderKind: "xyz_tile", tileUrlTemplate: `/tiles/${id}/{z}/{x}/{y}.png` }),
    createdAt: 1000,
    updatedAt: 1000,
  };
}

describe("unifiedZOrder — 9-Anchor Deterministic Stack & Grouping", () => {
  it("defines the exact 9 canonical anchor IDs in strict bottom-to-top rank order", () => {
    assert.deepEqual(ANCHOR_ORDER_BOTTOM_UP, [
      "eostage-anchor-basemap",
      "eostage-anchor-raster-bottom",
      "eostage-anchor-raster-top",
      "eostage-anchor-swipe-clip",
      "eostage-anchor-place-labels",
      "eostage-anchor-catalog-footprints",
      "eostage-anchor-vector-top",
      "eostage-anchor-deck-top",
      "eostage-anchor-aoi-top",
    ]);
    assert.equal(ANCHOR_ORDER_BOTTOM_UP.length, 9);
    for (let i = 0; i < ANCHOR_ORDER_BOTTOM_UP.length; i += 1) {
      assert.equal(ANCHOR_RANK_MAP[ANCHOR_ORDER_BOTTOM_UP[i]], i);
      assert.equal(getAnchorRank(ANCHOR_ORDER_BOTTOM_UP[i]), i);
    }
  });

  it("maps every LayerOrigin to its exact default group, anchor, and i18n badge key", () => {
    for (const origin of LAYER_ORIGINS) {
      assert.ok(ORIGIN_BADGE_I18N_KEYS[origin].startsWith("layerOrigin."));
    }

    assert.deepEqual(resolveDefaultGroupAndAnchor("aoi_boundary", "aoi_outline"), {
      groupId: "aoi",
      zSlot: UNIFIED_ANCHOR_AOI_TOP,
    });
    assert.deepEqual(resolveDefaultGroupAndAnchor("local_file", "geojson_vector"), {
      groupId: "vectors_top",
      zSlot: UNIFIED_ANCHOR_VECTOR_TOP,
    });
    assert.deepEqual(resolveDefaultGroupAndAnchor("local_file", "pmtiles_vector"), {
      groupId: "vectors_top",
      zSlot: UNIFIED_ANCHOR_VECTOR_TOP,
    });
    assert.deepEqual(resolveDefaultGroupAndAnchor("local_file", "cog_image"), {
      groupId: "rasters",
      zSlot: UNIFIED_ANCHOR_RASTER_TOP,
    });
    assert.deepEqual(resolveDefaultGroupAndAnchor("open_science", "geojson_vector"), {
      groupId: "vectors_top",
      zSlot: UNIFIED_ANCHOR_VECTOR_TOP,
    });
    assert.deepEqual(resolveDefaultGroupAndAnchor("open_science", "cog_image"), {
      groupId: "rasters",
      zSlot: UNIFIED_ANCHOR_RASTER_TOP,
    });
    assert.deepEqual(resolveDefaultGroupAndAnchor("geo_compute", "geojson_vector"), {
      groupId: "vectors_top",
      zSlot: UNIFIED_ANCHOR_VECTOR_TOP,
    });
    assert.deepEqual(resolveDefaultGroupAndAnchor("gee_cloud", "xyz_tile"), {
      groupId: "rasters",
      zSlot: UNIFIED_ANCHOR_RASTER_TOP,
    });
    assert.deepEqual(resolveDefaultGroupAndAnchor("insar_product", "deck_overlay"), {
      groupId: "vectors_top",
      zSlot: UNIFIED_ANCHOR_DECK_TOP,
    });
    assert.deepEqual(resolveDefaultGroupAndAnchor("insar_product", "cog_image"), {
      groupId: "rasters",
      zSlot: UNIFIED_ANCHOR_RASTER_TOP,
    });
    assert.deepEqual(resolveDefaultGroupAndAnchor("search_footprint", "geojson_vector"), {
      groupId: "search_footprints",
      zSlot: UNIFIED_ANCHOR_CATALOG_FOOTPRINTS,
    });
    assert.deepEqual(resolveDefaultGroupAndAnchor("xyz_basemap", "xyz_tile"), {
      groupId: "basemap",
      zSlot: UNIFIED_ANCHOR_BASEMAP,
    });
    assert.deepEqual(
      resolveDefaultGroupAndAnchor("xyz_basemap", "xyz_tile", { isPlaceLabels: true }),
      {
        groupId: "basemap",
        zSlot: UNIFIED_ANCHOR_PLACE_LABELS,
      },
    );
    assert.deepEqual(resolveDefaultGroupAndAnchor("xyz_basemap", "hillshade_mdow"), {
      groupId: "terrain_relief",
      zSlot: UNIFIED_ANCHOR_RASTER_BOTTOM,
    });
    assert.deepEqual(resolveDefaultGroupAndAnchor("xyz_basemap", "terrain_dem"), {
      groupId: "terrain_relief",
      zSlot: UNIFIED_ANCHOR_RASTER_BOTTOM,
    });
  });

  it("sorts layers deterministically by 9-anchor strata while preserving intra-slot order", () => {
    const layers: Record<string, UnifiedMapLayer> = {
      basemap: makeLayer("basemap", "xyz_basemap", "xyz_tile"),
      hillshade: makeLayer("hillshade", "xyz_basemap", "hillshade_mdow"),
      rasterLocal: makeLayer("rasterLocal", "local_file", "cog_image"),
      rasterGee: makeLayer("rasterGee", "gee_cloud", "xyz_tile"),
      labels: makeLayer("labels", "xyz_basemap", "xyz_tile", {
        payload: { renderKind: "xyz_tile", tileUrlTemplate: "/labels/{z}/{x}/{y}.png", isPlaceLabels: true },
      }),
      footprints: makeLayer("footprints", "search_footprint", "geojson_vector"),
      vecOpenSci: makeLayer("vecOpenSci", "open_science", "geojson_vector"),
      deckInsar: makeLayer("deckInsar", "insar_product", "deck_overlay"),
      aoi: makeLayer("aoi", "aoi_boundary", "aoi_outline"),
    };

    // Intentionally scrambled order with rasterLocal before rasterGee
    const scrambled = [
      "basemap",
      "rasterLocal",
      "aoi",
      "footprints",
      "hillshade",
      "rasterGee",
      "deckInsar",
      "labels",
      "vecOpenSci",
    ];

    const sortedTopDown = sortOrderedLayerIdsByStrata(scrambled, layers);
    assert.deepEqual(sortedTopDown, [
      "aoi",
      "deckInsar",
      "vecOpenSci",
      "footprints",
      "labels",
      "rasterLocal",
      "rasterGee",
      "hillshade",
      "basemap",
    ]);
  });

  it("enforces same-zSlot reorder policy (allows cross-origin rasters, blocks cross-slot drops)", () => {
    const aoi = makeLayer("aoi", "aoi_boundary", "aoi_outline", { reorderable: false });
    const vecLocal = makeLayer("vecLocal", "local_file", "geojson_vector");
    const rasterLocal = makeLayer("rasterLocal", "local_file", "cog_image");
    const rasterGee = makeLayer("rasterGee", "gee_cloud", "xyz_tile");
    const rasterInsar = makeLayer("rasterInsar", "insar_product", "cog_image");
    const basemap = makeLayer("basemap", "xyz_basemap", "xyz_tile", { reorderable: false });

    assert.equal(canReorderLayers(rasterLocal, rasterGee), true);
    assert.equal(canReorderLayers(rasterLocal, rasterInsar), true);
    assert.equal(canReorderLayers(rasterLocal, vecLocal), false);
    assert.equal(canReorderLayers(rasterLocal, aoi), false);
    assert.equal(canReorderLayers(rasterLocal, basemap), false);

    const layersById: Record<string, UnifiedMapLayer> = {
      aoi,
      vecLocal,
      rasterLocal,
      rasterGee,
      rasterInsar,
      basemap,
    };
    const order = ["aoi", "vecLocal", "rasterLocal", "rasterGee", "rasterInsar", "basemap"];

    // Move rasterInsar (idx 4) above rasterLocal (idx 2) within rasters slot -> allowed
    const reordered = computeReorderedIds(order, layersById, "rasterInsar", 2);
    assert.deepEqual(reordered, [
      "aoi",
      "vecLocal",
      "rasterInsar",
      "rasterLocal",
      "rasterGee",
      "basemap",
    ]);

    // Move rasterLocal up across boundary into vecLocal (idx 1) -> rejected
    assert.equal(computeMovedByDeltaIds(order, layersById, "rasterLocal", -1), null);
    // Move rasterLocal down within rasters slot -> allowed
    assert.deepEqual(computeMovedByDeltaIds(order, layersById, "rasterLocal", 1), [
      "aoi",
      "vecLocal",
      "rasterGee",
      "rasterLocal",
      "rasterInsar",
      "basemap",
    ]);
  });

  it("buildRenderPlanBottomUp emits exact bottom-to-top anchor order, routes swipe right to swipe-clip, and honors group visibility", () => {
    const layersById: Record<string, UnifiedMapLayer> = {
      aoi: makeLayer("aoi", "aoi_boundary", "aoi_outline"),
      deck: makeLayer("deck", "insar_product", "deck_overlay"),
      vec: makeLayer("vec", "local_file", "geojson_vector"),
      fp: makeLayer("fp", "search_footprint", "geojson_vector"),
      labels: makeLayer("labels", "xyz_basemap", "xyz_tile", {
        payload: { renderKind: "xyz_tile", tileUrlTemplate: "/l/{z}/{x}/{y}.png", isPlaceLabels: true },
      }),
      rTop: makeLayer("rTop", "gee_cloud", "xyz_tile"),
      rBot: makeLayer("rBot", "local_file", "cog_image"),
      hs: makeLayer("hs", "xyz_basemap", "hillshade_mdow"),
      base: makeLayer("base", "xyz_basemap", "xyz_tile"),
      broken: makeLayer("broken", "local_file", "cog_image", { hydrationStatus: "error" }),
    };

    const ws: UnifiedWorkspaceSnapshot = {
      workspaceId: "manual",
      orderedLayerIds: ["aoi", "deck", "vec", "fp", "labels", "rTop", "rBot", "broken", "hs", "base"],
      layersById,
      groupVisible: createDefaultGroupVisibility(),
      groupCollapsed: createDefaultGroupCollapsed(),
      swipe: {
        active: true,
        leftLayerId: "rBot",
        rightLayerId: "rTop",
        splitRatio: 0.5,
      },
      inspectedLayerId: null,
      probeLayerId: null,
      viewportCommand: null,
      revision: 1,
    };

    const plan = buildRenderPlanBottomUp(ws);
    assert.deepEqual(
      plan.map((p) => [p.layer.id, p.beforeAnchorId]),
      [
        ["base", UNIFIED_ANCHOR_BASEMAP],
        ["hs", UNIFIED_ANCHOR_RASTER_BOTTOM],
        ["rBot", UNIFIED_ANCHOR_RASTER_TOP],
        ["rTop", UNIFIED_ANCHOR_SWIPE_CLIP],
        ["labels", UNIFIED_ANCHOR_PLACE_LABELS],
        ["fp", UNIFIED_ANCHOR_CATALOG_FOOTPRINTS],
        ["vec", UNIFIED_ANCHOR_VECTOR_TOP],
        ["deck", UNIFIED_ANCHOR_DECK_TOP],
        ["aoi", UNIFIED_ANCHOR_AOI_TOP],
      ],
    );

    // Hiding search_footprints group removes `fp` from render plan without mutating layer.style.visible
    ws.groupVisible.search_footprints = false;
    const planHiddenFp = buildRenderPlanBottomUp(ws);
    assert.equal(planHiddenFp.some((p) => p.layer.id === "fp"), false);
    assert.equal(ws.layersById.fp.style.visible, true);
  });

  it("groupLayersForPanel preserves canonical 6-group top-down order and collapse flags", () => {
    const layersById: Record<string, UnifiedMapLayer> = {
      aoi: makeLayer("aoi", "aoi_boundary", "aoi_outline"),
      r1: makeLayer("r1", "local_file", "cog_image"),
    };
    const ws: UnifiedWorkspaceSnapshot = {
      workspaceId: "manual",
      orderedLayerIds: ["aoi", "r1"],
      layersById,
      groupVisible: createDefaultGroupVisibility(),
      groupCollapsed: { ...createDefaultGroupCollapsed(), rasters: true },
      swipe: createDefaultSwipeState(),
      inspectedLayerId: null,
      probeLayerId: null,
      viewportCommand: null,
      revision: 1,
    };

    const nonEmpty = groupLayersForPanel(ws);
    assert.deepEqual(
      nonEmpty.map((g) => [g.groupId, g.collapsed, g.layers.map((l) => l.id)]),
      [
        ["aoi", false, ["aoi"]],
        ["rasters", true, ["r1"]],
      ],
    );

    const allSix = groupLayersForPanel(ws, { includeEmpty: true });
    assert.deepEqual(
      allSix.map((g) => g.groupId),
      [...GROUP_DISPLAY_ORDER_TOP_DOWN],
    );
  });

  it("P1-2: buildRenderPlanBottomUp only routes swipe right to swipe-clip when both layers are swipeEligible and effectively visible", () => {
    const rLeft = makeLayer("rLeft", "local_file", "cog_image");
    const rRight = makeLayer("rRight", "gee_cloud", "xyz_tile");
    const vecIneligible = makeLayer("vecIneligible", "open_science", "geojson_vector", {
      swipeEligible: false,
    });

    // Left layer hidden -> right layer must remain at raster-top, not swipe-clip
    const wsHiddenLeft: UnifiedWorkspaceSnapshot = {
      workspaceId: "manual",
      orderedLayerIds: ["rRight", "rLeft"],
      layersById: {
        rLeft: { ...rLeft, style: { ...rLeft.style, visible: false } },
        rRight,
      },
      groupVisible: createDefaultGroupVisibility(),
      groupCollapsed: createDefaultGroupCollapsed(),
      swipe: { active: true, leftLayerId: "rLeft", rightLayerId: "rRight", splitRatio: 0.5 },
      inspectedLayerId: null,
      probeLayerId: null,
      viewportCommand: null,
      revision: 1,
    };
    const planHiddenLeft = buildRenderPlanBottomUp(wsHiddenLeft);
    assert.equal(
      planHiddenLeft.find((p) => p.layer.id === "rRight")?.beforeAnchorId,
      UNIFIED_ANCHOR_RASTER_TOP,
    );

    // Left layer swipeEligible === false -> right layer must remain at raster-top
    const wsIneligible: UnifiedWorkspaceSnapshot = {
      workspaceId: "manual",
      orderedLayerIds: ["vecIneligible", "rRight"],
      layersById: { vecIneligible, rRight },
      groupVisible: createDefaultGroupVisibility(),
      groupCollapsed: createDefaultGroupCollapsed(),
      swipe: { active: true, leftLayerId: "vecIneligible", rightLayerId: "rRight", splitRatio: 0.5 },
      inspectedLayerId: null,
      probeLayerId: null,
      viewportCommand: null,
      revision: 1,
    };
    const planIneligible = buildRenderPlanBottomUp(wsIneligible);
    assert.equal(
      planIneligible.find((p) => p.layer.id === "rRight")?.beforeAnchorId,
      UNIFIED_ANCHOR_RASTER_TOP,
    );
  });

  it("P2-2: groupLayersForPanel respects strata order via sortOrderedLayerIdsByStrata even on unsorted inputs", () => {
    const vecTop = makeLayer("vecTop", "local_file", "geojson_vector");
    const deckTop = makeLayer("deckTop", "insar_product", "deck_overlay");
    // Both belong to vectors_top group, but deckTop has higher zSlot (deck-top > vector-top)
    const ws: UnifiedWorkspaceSnapshot = {
      workspaceId: "manual",
      orderedLayerIds: ["vecTop", "deckTop"],
      layersById: { vecTop, deckTop },
      groupVisible: createDefaultGroupVisibility(),
      groupCollapsed: createDefaultGroupCollapsed(),
      swipe: createDefaultSwipeState(),
      inspectedLayerId: null,
      probeLayerId: null,
      viewportCommand: null,
      revision: 1,
    };

    const grouped = groupLayersForPanel(ws);
    assert.equal(grouped.length, 1);
    assert.deepEqual(
      grouped[0].layers.map((l) => l.id),
      ["deckTop", "vecTop"],
    );
  });
});
