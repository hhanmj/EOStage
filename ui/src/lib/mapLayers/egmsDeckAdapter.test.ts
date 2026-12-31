import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import {
  COMMUNITY_MIRROR_PROVENANCE,
  DEFAULT_EGMS_MAX_ABS_VELOCITY_MM_YR,
  DEFAULT_EGMS_TEMPORAL_COHERENCE_MIN,
  EGMS_ATTRIBUTION,
  OFFICIAL_EGMS_PROVENANCE,
  buildEgmsDeckLayerInput,
  filterAndColorEgmsSamples,
  isValidCommunityMirrorDataset,
  materializeEgmsDeckProps,
  sampleEgmsVelocityRgba,
  upsertEgmsDeckLayer,
  type EgmsGridDatasetPayload,
  type EgmsPointDatasetPayload,
} from "./egmsDeckAdapter.ts";
import { createUnifiedMapLayerStore } from "./unifiedMapLayerStore.ts";
import { UNIFIED_ANCHOR_DECK_TOP } from "./unifiedTypes.ts";
import { DeckOverlayBridge } from "../spatial/deckOverlayBridge.ts";
import {
  CLMS_EGMS_KEYRING_SERVICE,
  MAX_CLMS_SERVICE_KEY_BYTES,
  egmsCredentialClear,
  egmsCredentialSave,
  egmsCredentialStatus,
  egmsDownloadTile,
  egmsSearchTiles,
  extractEgmsErrorCode,
  formatEgmsIpcError,
  normalizeEgmsCredentialStatus,
  setEgmsInvokerForTest,
  validateClmsServiceKeyJson,
} from "../egmsBridge.ts";

const SYNTHETIC_SERVICE_KEY = JSON.stringify({
  client_id: "synthetic-client",
  user_id: "synthetic-user",
  token_uri: "https://land.copernicus.eu/@@oauth2-token",
  private_key: "SYNTHETIC_KEY_PLACEHOLDER",
});

afterEach(() => {
  setEgmsInvokerForTest(null);
});

describe("egmsDeckAdapter", () => {
  it("preserves 0.0 and -0.0 as finite midpoint values and rejects non-finite/NoData values", () => {
    const zeroColor = sampleEgmsVelocityRgba(0.0, "roma", 20);
    const negZeroColor = sampleEgmsVelocityRgba(-0.0, "roma", 20);
    assert.ok(zeroColor, "0.0 must be preserved as finite");
    assert.deepEqual(zeroColor, negZeroColor);

    const negExtreme = sampleEgmsVelocityRgba(-20, "roma", 20);
    const posExtreme = sampleEgmsVelocityRgba(20, "roma", 20);
    assert.ok(negExtreme && posExtreme);
    assert.notDeepEqual(negExtreme, zeroColor);
    assert.notDeepEqual(posExtreme, zeroColor);

    assert.equal(sampleEgmsVelocityRgba(Number.NaN, "roma", 20), null);
    assert.equal(sampleEgmsVelocityRgba(Number.POSITIVE_INFINITY, "roma", 20), null);
    assert.equal(sampleEgmsVelocityRgba(Number.NEGATIVE_INFINITY, "roma", 20), null);
    assert.equal(sampleEgmsVelocityRgba(null, "roma", 20), null);
    assert.equal(sampleEgmsVelocityRgba(undefined, "roma", 20), null);
    assert.equal(sampleEgmsVelocityRgba(-9999, "roma", 20, { nodataValue: -9999 }), null);

    const vikNeg = sampleEgmsVelocityRgba(-20, "vik", 20);
    const vikPos = sampleEgmsVelocityRgba(20, "vik", 20);
    const vikRNeg = sampleEgmsVelocityRgba(-20, "vik_r", 20);
    const vikRPos = sampleEgmsVelocityRgba(20, "vik_r", 20);
    assert.deepEqual(vikNeg, vikRPos);
    assert.deepEqual(vikPos, vikRNeg);
    assert.deepEqual(
      sampleEgmsVelocityRgba(0, "vik", 20),
      sampleEgmsVelocityRgba(0, "vik_r", 20),
    );
  });

  it("enforces strict [0, 1] temporalCoherenceMin validation and keeps 0.0 velocity finite", () => {
    const dataset: EgmsPointDatasetPayload = {
      kind: "points",
      id: "burst-101",
      level: "L2b",
      release: "2020-2025",
      direction: "Ascending",
      swath: "IW2",
      relativeOrbit: 117,
      points: [
        { pid: "p-zero", lon: 11.1, lat: 43.1, meanVelocityMmYr: 0.0, temporalCoherence: 0.9 },
        { pid: "p-edge", lon: 11.2, lat: 43.2, meanVelocityMmYr: -5.5, temporalCoherence: 0.7 },
        { pid: "p-low", lon: 11.3, lat: 43.3, meanVelocityMmYr: 8.0, temporalCoherence: 0.69 },
        { pid: "p-coh-zero", lon: 11.35, lat: 43.35, meanVelocityMmYr: 1.2, temporalCoherence: 0.0 },
        { pid: "p-coh-over", lon: 11.36, lat: 43.36, meanVelocityMmYr: 2.0, temporalCoherence: 1.5 },
        { pid: "p-coh-neg", lon: 11.37, lat: 43.37, meanVelocityMmYr: 2.0, temporalCoherence: -0.1 },
        { pid: "p-coh-missing", lon: 11.38, lat: 43.38, meanVelocityMmYr: 2.0 },
        { pid: "p-coh-nan", lon: 11.39, lat: 43.39, meanVelocityMmYr: 2.0, temporalCoherence: Number.NaN },
        { pid: "p-nan", lon: 11.4, lat: 43.4, meanVelocityMmYr: Number.NaN, temporalCoherence: 0.95 },
        { pid: "p-nodata", lon: 11.5, lat: 43.5, meanVelocityMmYr: -9999, temporalCoherence: 0.95 },
      ],
    };

    const resDefault = filterAndColorEgmsSamples(dataset, { nodataValue: -9999 });
    assert.equal(resDefault.temporalCoherenceMin, DEFAULT_EGMS_TEMPORAL_COHERENCE_MIN);
    assert.equal(resDefault.maxAbsVelocityMmYr, DEFAULT_EGMS_MAX_ABS_VELOCITY_MM_YR);
    assert.equal(resDefault.totalInputCount, 10);
    assert.equal(resDefault.keptCount, 2);
    assert.equal(resDefault.filteredOutLowCoherence, 6);
    assert.equal(resDefault.filteredOutInvalidValue, 2);
    assert.deepEqual(resDefault.data.map((d) => d.id), ["p-zero", "p-edge"]);
    assert.equal(resDefault.data[0].meanVelocityMmYr, 0);
    assert.deepEqual(resDefault.bbox, [11.1, 43.1, 11.2, 43.2]);

    // When requireTemporalCoherence is explicitly false (e.g. L3 Ortho without coherence column),
    // missing coherence is allowed while present values are still strictly validated against [min, 1.0].
    const resOptionalCoh = filterAndColorEgmsSamples(dataset, {
      temporalCoherenceMin: 0.7,
      requireTemporalCoherence: false,
      nodataValue: -9999,
    });
    assert.deepEqual(
      resOptionalCoh.data.map((d) => d.id),
      ["p-zero", "p-edge", "p-coh-missing"],
    );

    // When temporalCoherenceMin is 0.0, finite coherence 0.0 and missing coherence are kept,
    // while out-of-range (1.5, -0.1) and NaN coherence are still rejected.
    const resAllCoh = filterAndColorEgmsSamples(dataset, {
      temporalCoherenceMin: 0.0,
      nodataValue: -9999,
    });
    assert.deepEqual(
      resAllCoh.data.map((d) => d.id),
      ["p-zero", "p-edge", "p-low", "p-coh-zero", "p-coh-missing"],
    );
  });

  it("includes Deck.gl accessors, ephemeral guard, provenance restrictions, and official/mirror coexistence", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });

    const l2aOfficial: EgmsPointDatasetPayload = {
      kind: "points",
      id: "tile-eu-42",
      level: "L2a",
      release: "2020-2025",
      sourceMode: "official",
      points: [
        { pid: "pt1", lon: 12.0, lat: 44.0, meanVelocityMmYr: 0.0, temporalCoherence: 0.85 },
        { pid: "pt2", lon: 12.1, lat: 44.1, meanVelocityMmYr: -12.0, temporalCoherence: 0.92 },
      ],
    };

    const pointLayer = upsertEgmsDeckLayer(store, "manual", l2aOfficial, {
      colormapId: "vik_r",
      maxAbsVelocityMmYr: 15,
    });
    assert.equal(pointLayer.origin, "insar_product");
    assert.equal(pointLayer.renderKind, "deck_overlay");
    assert.equal(pointLayer.groupId, "vectors_top");
    assert.equal(pointLayer.zSlot, UNIFIED_ANCHOR_DECK_TOP);
    assert.equal(pointLayer.swipeEligible, false);
    assert.equal(pointLayer.metadata?.ephemeral, true);
    assert.equal(pointLayer.payload.renderKind, "deck_overlay");
    assert.equal(pointLayer.payload.deckLayerType, "ScatterplotLayer");
    assert.equal(pointLayer.payload.deckProps.getPosition, "@@=position");
    assert.equal(pointLayer.payload.deckProps.getFillColor, "@@=color");
    assert.equal(pointLayer.payload.deckProps.getColor, "@@=color");

    const materialized = materializeEgmsDeckProps(pointLayer.payload.deckProps);
    assert.equal(typeof materialized.getPosition, "function");
    assert.equal(typeof materialized.getFillColor, "function");
    const sampleDatum = (pointLayer.payload.deckProps.data as Array<Record<string, unknown>>)[0];
    assert.deepEqual(
      (materialized.getPosition as (d: Record<string, unknown>) => unknown)(sampleDatum),
      [12.0, 44.0],
    );
    assert.deepEqual(
      (materialized.getFillColor as (d: Record<string, unknown>) => unknown)(sampleDatum),
      sampleDatum.color,
    );

    // Same tile ID from Community Preview Mirror (strictly L2a + 2019-2023) MUST coexist!
    const l2aMirror: EgmsPointDatasetPayload = {
      kind: "points",
      id: "tile-eu-42",
      level: "L2a",
      release: "2019-2023",
      sourceMode: "community_preview",
      filePath: "/workspace/downloads/egms/mirror_l2a.parquet",
      points: [
        { pid: "m1", lon: 12.0, lat: 44.0, meanVelocityMmYr: -4.0, temporalCoherence: 0.88 },
      ],
    };
    const mirrorLayer = upsertEgmsDeckLayer(store, "manual", l2aMirror);
    assert.notEqual(mirrorLayer.id, pointLayer.id);
    assert.ok(pointLayer.id.includes("official"));
    assert.ok(mirrorLayer.id.includes("mirror"));
    assert.equal(mirrorLayer.metadata?.provenance, COMMUNITY_MIRROR_PROVENANCE);
    assert.equal(mirrorLayer.metadata?.ephemeral, false);
    assert.equal(mirrorLayer.provenance.filePath, "/workspace/downloads/egms/mirror_l2a.parquet");
    assert.equal(store.getWorkspaceSnapshot("manual").orderedLayerIds.length, 2);

    // L3 or non-2019-2023 mirror provenance MUST be rejected
    const invalidL3Mirror: EgmsGridDatasetPayload = {
      kind: "grid",
      id: "EGMS_L3_E40N20_100km_U",
      level: "L3",
      release: "2019-2023",
      orthoComponent: "U",
      sourceMode: "community_preview",
      cells: [{ cellId: "c1", lon: 10.0, lat: 45.0, meanVelocityMmYr: -3.2, temporalCoherence: 0.9 }],
    };
    assert.equal(isValidCommunityMirrorDataset(invalidL3Mirror), false);
    assert.throws(() => buildEgmsDeckLayerInput(invalidL3Mirror), /EGMS_MIRROR_PROVENANCE_INVALID/);

    // Explicit layerId still namespaces by provenance, and tile-A vs tile-a NEVER collide!
    const caseUpper = buildEgmsDeckLayerInput(
      { ...l2aOfficial, id: "tile-A" },
      { ephemeral: false },
    );
    const caseLower = buildEgmsDeckLayerInput({ ...l2aOfficial, id: "tile-a" });
    assert.notEqual(caseUpper.id, caseLower.id);
    assert.equal(caseUpper.metadata?.ephemeral, true, "ephemeral:false without filePath must stay ephemeral");

    const explicitOfficial = buildEgmsDeckLayerInput(l2aOfficial, { layerId: "shared-id" });
    const explicitMirror = buildEgmsDeckLayerInput(
      { ...l2aMirror, filePath: undefined },
      { layerId: "shared-id" },
    );
    assert.notEqual(explicitOfficial.id, explicitMirror.id);
    assert.ok(explicitOfficial.id.includes("official"));
    assert.ok(explicitMirror.id.includes("mirror"));
    assert.equal(explicitMirror.metadata?.ephemeral, true);

    // Official L3 100 m grid builds cleanly with GridCellLayer + component in ID
    const l3Official: EgmsGridDatasetPayload = {
      kind: "grid",
      id: "EGMS_L3_E40N20_100km",
      level: "L3",
      release: "2020-2025",
      orthoComponent: "U",
      sourceMode: "official",
      cells: [
        { cellId: "c1", lon: 10.0, lat: 45.0, meanVelocityMmYr: -3.2, temporalCoherence: 0.92 },
        { cellId: "c2", lon: 10.001, lat: 45.001, meanVelocityMmYr: 0.0, temporalCoherence: 0.8 },
      ],
    };
    const gridLayer = upsertEgmsDeckLayer(store, "manual", l3Official, { colormapId: "roma" });
    assert.equal(gridLayer.payload.renderKind, "deck_overlay");
    assert.equal(gridLayer.payload.deckLayerType, "GridCellLayer");
    assert.equal(gridLayer.payload.deckProps.cellSize, 100);
    assert.equal(gridLayer.metadata?.attribution, EGMS_ATTRIBUTION);
    assert.equal(gridLayer.metadata?.provenance, OFFICIAL_EGMS_PROVENANCE);
    assert.ok(gridLayer.id.includes("-u-"));

    // Default requireTemporalCoherence keeps L3 cells without coherence (incl. 0.0 velocity)
    // while still rejecting invalid/low coherence when present and still dropping L2a missing coherence.
    const l3NoCohColumn = buildEgmsDeckLayerInput({
      kind: "grid",
      id: "EGMS_L3_NO_COH",
      level: "L3",
      release: "2020-2025",
      orthoComponent: "U",
      sourceMode: "official",
      cells: [
        { cellId: "nc-zero", lon: 10.0, lat: 45.0, meanVelocityMmYr: 0.0 },
        { cellId: "nc-neg", lon: 10.01, lat: 45.01, meanVelocityMmYr: -8.5 },
        { cellId: "nc-bad-high", lon: 10.02, lat: 45.02, meanVelocityMmYr: 1.0, temporalCoherence: 1.5 },
        { cellId: "nc-low", lon: 10.03, lat: 45.03, meanVelocityMmYr: 1.0, temporalCoherence: 0.4 },
      ],
    });
    assert.equal(l3NoCohColumn.payload.renderKind, "deck_overlay");
    assert.deepEqual(
      (l3NoCohColumn.payload.deckProps.data as Array<{ id?: string }>).map((d) => d.id),
      ["nc-zero", "nc-neg"],
    );

    const l2aMissingCoh = buildEgmsDeckLayerInput({
      kind: "points",
      id: "EGMS_L2A_MISSING_COH",
      level: "L2a",
      release: "2020-2025",
      sourceMode: "official",
      points: [
        { pid: "l2a-no-coh", lon: 10.0, lat: 45.0, meanVelocityMmYr: -3.0 },
        { pid: "l2a-ok", lon: 10.01, lat: 45.01, meanVelocityMmYr: -3.0, temporalCoherence: 0.85 },
      ],
    });
    assert.equal(l2aMissingCoh.payload.renderKind, "deck_overlay");
    assert.deepEqual(
      (l2aMissingCoh.payload.deckProps.data as Array<{ id?: string }>).map((d) => d.id),
      ["l2a-ok"],
    );

    const bridge = new DeckOverlayBridge();
    const descriptors = bridge.reconcileUnified([pointLayer, mirrorLayer, gridLayer]);
    assert.equal(descriptors.length, 3);
    for (const d of descriptors) {
      assert.equal(d.beforeId, UNIFIED_ANCHOR_DECK_TOP);
    }
  });
});

describe("egmsBridge IPC contracts and security validation", () => {
  it("validates size and schema client-side, uses quiet non-Tauri status fallback, and maps codes", async () => {
    // Without test override and outside Tauri, status falls back quietly to none.
    const quiet = await egmsCredentialStatus();
    assert.deepEqual(quiet, {
      status: "none",
      configured: false,
      keyring_service: CLMS_EGMS_KEYRING_SERVICE,
    });

    assert.equal(validateClmsServiceKeyJson("   ").ok, false);
    assert.equal(validateClmsServiceKeyJson("[]").ok, false);
    assert.equal(validateClmsServiceKeyJson('{"client_id":"a"}').ok, false);
    const oversized = JSON.stringify({
      client_id: "c",
      user_id: "u",
      token_uri: "https://land.copernicus.eu/@@oauth2-token",
      private_key: "x".repeat(MAX_CLMS_SERVICE_KEY_BYTES + 10),
    });
    const oversizedCheck = validateClmsServiceKeyJson(oversized);
    assert.equal(oversizedCheck.ok, false);
    if (!oversizedCheck.ok) {
      assert.equal(oversizedCheck.code, "EGMS_CREDENTIAL_TOO_LARGE");
    }

    assert.equal(extractEgmsErrorCode(new Error("EGMS_WORKSPACE_UNAVAILABLE: missing")), "EGMS_WORKSPACE_UNAVAILABLE");
    assert.equal(extractEgmsErrorCode({ code: "CREDENTIAL_STORE_UNAVAILABLE" }), "CREDENTIAL_STORE_UNAVAILABLE");
    assert.equal(extractEgmsErrorCode("DL004 failed"), "DL004");

    const calls: Array<{ command: string; args?: Record<string, unknown> }> = [];
    setEgmsInvokerForTest(async <T>(command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args });
      if (command === "egms_credential_status") {
        return {
          status: "unexpected-leak-value",
          configured: true,
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
        } as T;
      }
      if (command === "egms_credential_save" || command === "egms_credential_clear") {
        return {
          status: command === "egms_credential_save" ? "set" : "none",
          configured: command === "egms_credential_save",
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
        } as T;
      }
      if (command === "egms_search_tiles") {
        return {
          ok: true,
          credential_status: "set",
          query_ids: ["q1"],
          tile_count: 0,
          tiles: [],
          remote_bboxes_queried: [],
          filtered_out_count: 0,
          release: "2020-2025",
          provenance: OFFICIAL_EGMS_PROVENANCE,
          attribution: EGMS_ATTRIBUTION,
        } as T;
      }
      return {
        workspace_id: "ws-1",
        saved_path: "/out/tile.zip",
        relative_path: "downloads/egms/tile.zip",
        sidecar_path: "/out/tile.zip.meta.json",
        sidecar_relative_path: "downloads/egms/tile.zip.meta.json",
        filename: "tile.zip",
        bytes_written: 128,
        sha256: "abc",
        zip_entries: 1,
        zip_uncompressed_bytes: 256,
        provenance: OFFICIAL_EGMS_PROVENANCE,
        attribution: EGMS_ATTRIBUTION,
        retrieved_at_utc: "2026-12-31T00:00:00Z",
      } as T;
    });

    const statusRes = await egmsCredentialStatus();
    assert.deepEqual(statusRes, {
      status: "unavailable",
      configured: false,
      keyring_service: CLMS_EGMS_KEYRING_SERVICE,
    });

    const saveRes = await egmsCredentialSave(SYNTHETIC_SERVICE_KEY);
    assert.equal(saveRes.status, "set");
    const clearRes = await egmsCredentialClear();
    assert.equal(clearRes.status, "none");

    await egmsSearchTiles({ bbox: [11, 43, 11.5, 43.5], level: "L3", release: "2020-2025" });
    await egmsDownloadTile({ filename: "tile.zip", query_id: "q1", level: "L3", release: "2020-2025" });

    assert.deepEqual(calls.map((c) => c.command), [
      "egms_credential_status",
      "egms_credential_save",
      "egms_credential_clear",
      "egms_search_tiles",
      "egms_download_tile",
    ]);
    assert.deepEqual(calls[1].args, { rawJson: SYNTHETIC_SERVICE_KEY });
    assert.equal(
      normalizeEgmsCredentialStatus({ status: "leak" as "none" }).status,
      "unavailable",
    );
    assert.equal(
      formatEgmsIpcError("-----BEGIN PRIVATE KEY-----secret", "SAFE_FALLBACK"),
      "SAFE_FALLBACK",
    );
  });
});
