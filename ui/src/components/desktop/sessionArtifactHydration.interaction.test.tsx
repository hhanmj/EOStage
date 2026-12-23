import assert from "node:assert/strict";
import test, { beforeEach } from "node:test";
import {
  extractSessionArtifactsFromEvents,
  hasHydratedSessionArtifact,
  hydrateSessionArtifactsOnLoad,
  resetSessionArtifactHydrationStateForTest,
} from "../../lib/sessionArtifactHydration";
import {
  getGeeLayerStoreSnapshot,
  pushGeeArtifactToMap,
  resetGeeLayerStoreForTest,
  type GeeArtifactRecord,
} from "../../lib/geeCloudSuiteClient";
import { getWorkspaceCloudSnapshot } from "../../lib/mapLayerStore";

function artifactRecord(artifactId: string, extra: Partial<GeeArtifactRecord> = {}): GeeArtifactRecord {
  return {
    artifact_id: artifactId,
    title: "Session Artifact",
    dataset_id: "COPERNICUS/S2_SR_HARMONIZED",
    operation: "index",
    bbox: [110, 30, 111, 31],
    tile_url_template: "/tiles/session/{z}/{x}/{y}.png",
    vis_min: -0.2,
    vis_max: 0.8,
    palette: ["#d73027", "#1a9850"],
    unit: "NDVI",
    stats: { mean: 0.42 },
    created_at: 1_750_000_000,
    ...extra,
  };
}

beforeEach(() => {
  resetGeeLayerStoreForTest();
  resetSessionArtifactHydrationStateForTest();
});

test("history replay hydrates agent:<sessionId> once per artifact id + event seq without mutating chat events", async () => {
  const events: any[] = [
    {
      seq: 12,
      kind: "workspace_sync",
      payload: {
        run_id: "run-1",
        session_id: "sess-a",
        action: "artifact_registered",
        artifact_id: "gee-art-history-1",
        artifact_kind: "index",
        auto_focus: true,
        default_panel_tab: "map",
      },
    },
  ];
  const eventsSnapshot = JSON.stringify(events);
  const readCalls: string[][] = [];

  const first = await hydrateSessionArtifactsOnLoad({
    sessionId: "sess-a",
    events,
    readArtifact: async (sid, artifactId) => {
      readCalls.push([sid, artifactId]);
      return artifactRecord(artifactId);
    },
  });
  assert.equal(first, 1);
  assert.deepEqual(readCalls, [["sess-a", "gee-art-history-1"]]);
  assert.equal(hasHydratedSessionArtifact("agent:sess-a", "gee-art-history-1", 12), true);

  const layers = getGeeLayerStoreSnapshot("agent:sess-a").layers;
  assert.equal(layers.length, 1);
  assert.equal(layers[0].id, "gee-art-history-1");
  assert.equal(layers[0].createdAtEventSeq, 12);
  assert.equal(getGeeLayerStoreSnapshot("manual").layers.length, 0, "history replay must stay workspace-isolated");
  assert.equal(JSON.stringify(events), eventsSnapshot, "replay must not re-emit/mutate chat events");

  // Idempotent: a second reload of the same session adds no duplicate layer and skips the IPC read.
  const second = await hydrateSessionArtifactsOnLoad({
    sessionId: "sess-a",
    events,
    readArtifact: async (sid, artifactId) => {
      readCalls.push([sid, artifactId]);
      return artifactRecord(artifactId);
    },
  });
  assert.equal(second, 0);
  assert.deepEqual(readCalls, [["sess-a", "gee-art-history-1"]]);
  assert.equal(getGeeLayerStoreSnapshot("agent:sess-a").layers.length, 1);
});

test("card-driven artifact registrations use created_at_event_seq for dedupe, rollback and dual-swipe hydration", async () => {
  const record = artifactRecord("gee-art-change-1", {
    operation: "change_detect",
    before_tile_url_template: "/tiles/before/{z}/{x}/{y}.png",
    after_tile_url_template: "/tiles/after/{z}/{x}/{y}.png",
  });
  const events: any[] = [
    {
      seq: 20,
      kind: "workspace_sync",
      payload: {
        run_id: "run-card",
        session_id: "sess-card",
        action: "artifact_registered",
        artifact_id: "gee-art-change-1",
        artifact_kind: "change_detect",
        auto_focus: false,
        default_panel_tab: "map",
        created_at_event_seq: 12,
      },
    },
  ];
  const discovered = extractSessionArtifactsFromEvents(events);
  assert.equal(discovered.length, 1);
  assert.equal(discovered[0].eventSeq, 12);

  const hydrated = await hydrateSessionArtifactsOnLoad({
    sessionId: "sess-card",
    events,
    readArtifact: async () => record,
  });
  assert.equal(hydrated, 1);
  const layers = getGeeLayerStoreSnapshot("agent:sess-card").layers;
  assert.deepEqual(
    layers.map((layer) => layer.id).sort(),
    ["gee-art-change-1-after", "gee-art-change-1-before"],
  );
  assert.ok(layers.every((layer) => layer.createdAtEventSeq === 12));
  const cloudSwipe = getWorkspaceCloudSnapshot("agent:sess-card").swipe;
  assert.equal(cloudSwipe.enabled, true);
  assert.equal(cloudSwipe.leftLayerId, "gee-art-change-1-before");
  assert.equal(cloudSwipe.rightLayerId, "gee-art-change-1-after");
  assert.equal(
    getGeeLayerStoreSnapshot("agent:sess-card").zoomTarget,
    null,
    "silent history hydration of a swipe artifact must not create a zoom target",
  );
});

test("silent swipe history hydration preserves the existing zoom target when autoZoom is false", async () => {
  const anchor = artifactRecord("gee-art-anchor-1", {
    bbox: [110, 30, 111, 31],
    tile_url_template: "/tiles/anchor/{z}/{x}/{y}.png",
  });
  pushGeeArtifactToMap(anchor, "single", "agent:sess-swipe-zoom", {
    createdAtEventSeq: 1,
    autoZoom: true,
  });
  const beforeZoom = getGeeLayerStoreSnapshot("agent:sess-swipe-zoom").zoomTarget;
  assert.ok(beforeZoom, "anchor layer should set an initial zoom target");

  const changeRecord = artifactRecord("gee-art-change-zoom", {
    bbox: [120, 30, 121, 31],
    operation: "change_detect",
    before_tile_url_template: "/tiles/before/{z}/{x}/{y}.png",
    after_tile_url_template: "/tiles/after/{z}/{x}/{y}.png",
  });
  const hydrated = await hydrateSessionArtifactsOnLoad({
    sessionId: "sess-swipe-zoom",
    events: [
      {
        seq: 12,
        kind: "workspace_sync",
        payload: {
          run_id: "run-z",
          session_id: "sess-swipe-zoom",
          action: "artifact_registered",
          artifact_id: "gee-art-change-zoom",
          artifact_kind: "change_detect",
          auto_focus: false,
          default_panel_tab: "map",
        },
      },
    ],
    readArtifact: async () => changeRecord,
    autoZoom: false,
  });
  assert.equal(hydrated, 1);
  const snapshot = getGeeLayerStoreSnapshot("agent:sess-swipe-zoom");
  assert.equal(snapshot.swipe.enabled, true);
  assert.deepEqual(
    snapshot.zoomTarget,
    beforeZoom,
    "autoZoom:false swipe restoration must preserve the existing viewport target",
  );
});

test("history replay falls back to legacy gee_artifact events and skips artifacts missing on disk", async () => {
  const events: any[] = [
    {
      seq: 7,
      kind: "gee_artifact",
      payload: {
        run_id: "run-old",
        call_id: "call-1",
        tool_id: "gee_cloud_analyze",
        summary: { artifact_id: "gee-art-legacy-1", operation: "index" },
      },
    },
    {
      seq: 9,
      kind: "workspace_sync",
      payload: {
        run_id: "run-old",
        session_id: "sess-old",
        action: "artifact_registered",
        artifact_id: "gee-art-missing",
        artifact_kind: "index",
      },
    },
  ];
  const discovered = extractSessionArtifactsFromEvents(events);
  assert.deepEqual(
    discovered.map((entry) => `${entry.artifactId}@${entry.eventSeq}`).sort(),
    ["gee-art-legacy-1@7", "gee-art-missing@9"],
  );

  const hydrated = await hydrateSessionArtifactsOnLoad({
    sessionId: "sess-old",
    events,
    readArtifact: async (_sid, artifactId) => {
      if (artifactId === "gee-art-missing") throw new Error("GEE_ARTIFACT_NOT_FOUND");
      return artifactRecord(artifactId);
    },
  });
  assert.equal(hydrated, 1);
  assert.deepEqual(
    getGeeLayerStoreSnapshot("agent:sess-old").layers.map((layer) => layer.id),
    ["gee-art-legacy-1"],
  );
});