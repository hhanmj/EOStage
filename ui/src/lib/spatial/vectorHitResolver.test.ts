import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  findMatchingVectorLayerSource,
  matchesVectorLayerId,
  resolveOriginalVectorFeature,
  stripInternalVectorFeatureProps,
  VECTOR_FEATURE_INDEX_PROP,
} from "./vectorHitResolver.ts";

describe("vectorHitResolver", () => {
  it("recognizes -outline, -line, -fill, -point, -circle, and base layer IDs without colliding with exact IDs", () => {
    assert.equal(matchesVectorLayerId("globe-external-vector:parcel", "globe-external-vector:parcel"), true);
    assert.equal(matchesVectorLayerId("globe-external-vector:parcel-outline", "globe-external-vector:parcel"), true);
    assert.equal(matchesVectorLayerId("globe-external-vector:parcel-line", "globe-external-vector:parcel"), true);
    assert.equal(matchesVectorLayerId("globe-external-vector:parcel-fill", "globe-external-vector:parcel"), true);
    assert.equal(matchesVectorLayerId("globe-external-vector:parcel-point", "globe-external-vector:parcel"), true);
    assert.equal(matchesVectorLayerId("globe-external-vector:parcel-circle", "globe-external-vector:parcel"), true);
    assert.equal(matchesVectorLayerId("globe-external-vector:parcel-other", "globe-external-vector:parcel"), false);

    const layers = [
      { id: "parcel", title: "Parcel" },
      { id: "parcel-outline", title: "Explicit Outline Layer" },
    ];
    // Exact base match wins over suffix match on an earlier layer
    const exactMatch = findMatchingVectorLayerSource(
      "globe-external-vector:parcel-outline",
      "globe-external-vector:",
      layers,
    );
    assert.equal(exactMatch?.id, "parcel-outline");

    // Standard -outline hit resolves back to the owning layer for both external and GEE prefixes
    const extHit = findMatchingVectorLayerSource(
      "globe-external-vector:insar:coherence-outline",
      "globe-external-vector:",
      [{ id: "insar:coherence", title: "InSAR Coherence" }],
    );
    assert.equal(extHit?.id, "insar:coherence");

    const geeHit = findMatchingVectorLayerSource(
      "globe-gee-vec-gee-boundary-outline",
      "globe-gee-vec-",
      [{ id: "gee-boundary", title: "GEE Boundary" }],
    );
    assert.equal(geeHit?.id, "gee-boundary");
  });

  it("resolves a tile-clipped polygon hit back to the full unclipped source polygon via index, id, properties, or spatial containment", () => {
    const fullPolygonA = {
      type: "Polygon",
      coordinates: [
        [
          [100, 20],
          [120, 20],
          [120, 40],
          [100, 40],
          [100, 20],
        ],
      ],
    };
    const fullPolygonB = {
      type: "Polygon",
      coordinates: [
        [
          [125, 20],
          [135, 20],
          [135, 30],
          [125, 30],
          [125, 20],
        ],
      ],
    };
    const sourceFc = {
      type: "FeatureCollection",
      features: [
        { id: "feat-a", type: "Feature", properties: { name: "Basin A", class: "study" }, geometry: fullPolygonA },
        { id: "feat-b", type: "Feature", properties: { name: "Basin B", class: "study" }, geometry: fullPolygonB },
      ],
    };
    const clippedFragment = {
      type: "Polygon",
      coordinates: [
        [
          [110, 30],
          [111, 30],
          [111, 31],
          [110, 31],
          [110, 30],
        ],
      ],
    };

    // Tier 1: stamped __eostage_feature_idx
    const byIdx = resolveOriginalVectorFeature(
      sourceFc,
      {
        properties: { [VECTOR_FEATURE_INDEX_PROP]: 0, name: "Basin A", class: "study" },
        geometry: clippedFragment,
      },
      [110.5, 30.5],
    );
    assert.deepEqual(byIdx?.geometry, fullPolygonA);

    // Tier 2: feature id
    const byId = resolveOriginalVectorFeature(
      sourceFc,
      { id: "feat-a", properties: {}, geometry: clippedFragment },
      [110.5, 30.5],
    );
    assert.deepEqual(byId?.geometry, fullPolygonA);

    // Tier 3: user properties
    const byProps = resolveOriginalVectorFeature(
      sourceFc,
      { properties: { name: "Basin A", class: "study" }, geometry: clippedFragment },
      [110.5, 30.5],
    );
    assert.deepEqual(byProps?.geometry, fullPolygonA);

    // Tier 4: duplicate properties tie-broken by click point containment
    const dupFc = {
      type: "FeatureCollection",
      features: [
        { type: "Feature", properties: { class: "study" }, geometry: fullPolygonA },
        { type: "Feature", properties: { class: "study" }, geometry: fullPolygonB },
      ],
    };
    const bySpatial = resolveOriginalVectorFeature(
      dupFc,
      { properties: { class: "study" }, geometry: clippedFragment },
      [130, 25],
    );
    assert.deepEqual(bySpatial?.geometry, fullPolygonB);

    // Restores full MultiPolygon when MapLibre returns a clipped single Polygon piece
    const fullMulti = {
      type: "MultiPolygon",
      coordinates: [fullPolygonA.coordinates, fullPolygonB.coordinates],
    };
    const multiResolved = resolveOriginalVectorFeature(
      { type: "Feature", properties: { region: "dual" }, geometry: fullMulti },
      { properties: { region: "dual" }, geometry: clippedFragment },
      [110.5, 30.5],
    );
    assert.deepEqual(multiResolved?.geometry, fullMulti);
    assert.equal(multiResolved?.geometry.type, "MultiPolygon");

    // Strips internal index property before handing to UI
    assert.deepEqual(
      stripInternalVectorFeatureProps({ [VECTOR_FEATURE_INDEX_PROP]: 0, name: "Basin A" }),
      { name: "Basin A" },
    );
  });

  it("falls back safely to null when no original source feature exists", () => {
    const res = resolveOriginalVectorFeature(
      undefined,
      { properties: { name: "Orphan" }, geometry: { type: "Polygon", coordinates: [] } },
      [110.5, 30.5],
    );
    assert.equal(res, null);
  });
});
