import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { I18nProvider } from "@/i18n";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  selectDesktopShellBridge,
  type SarDistortionAnalysisResult,
  type SpatialOrbitCatalogResponse,
} from "@/lib/desktopShellBridge";
import {
  publishSpatialGlobeCommand,
  resetSpatialGlobeBusForTest,
} from "@/lib/spatial/spatialGlobeBus";
import { publishSpatialWorkspacePayload } from "@/lib/spatial/workspaceSync";
import { SpatialGlobeWorkbench } from "./SpatialGlobeWorkbench";

const FAKE_PNG =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

const SAMPLE_DISTORTION: SarDistortionAnalysisResult = {
  ok: true,
  overlay_id: "sar-dist-test-1",
  bbox: [102.05, 29.55, 102.25, 29.75],
  dem_source: "AWS Terrarium DEM (Z11, 4 tiles)",
  dem_zoom: 11,
  grid_width: 128,
  grid_height: 128,
  pixel_size_m: 150.2,
  recommended_orbit: "descending",
  summary_zh: "推荐降轨：降轨有效观测面积 86.5% 优于升轨 64.2%",
  ascending: {
    stats: {
      orbit_direction: "ascending",
      look_side: "right",
      heading_deg: 348,
      look_azimuth_deg: 78,
      incidence_angle_deg: 39,
      normal_pct: 48.0,
      foreshortening_pct: 16.2,
      layover_pct: 28.1,
      shadow_pct: 7.7,
      usable_pct: 64.2,
      valid_pixels: 16384,
      total_pixels: 16384,
      dem_min_m: 1120,
      dem_max_m: 4480,
    },
    overlay_png_data_url: FAKE_PNG,
  },
  descending: {
    stats: {
      orbit_direction: "descending",
      look_side: "right",
      heading_deg: 192,
      look_azimuth_deg: 282,
      incidence_angle_deg: 39,
      normal_pct: 72.1,
      foreshortening_pct: 14.4,
      layover_pct: 9.8,
      shadow_pct: 3.7,
      usable_pct: 86.5,
      valid_pixels: 16384,
      total_pixels: 16384,
      dem_min_m: 1120,
      dem_max_m: 4480,
    },
    overlay_png_data_url: FAKE_PNG,
  },
};

const SAMPLE_ORBITS: SpatialOrbitCatalogResponse = {
  ok: true,
  fetched_at_unix: Math.floor(Date.now() / 1000),
  source: "Test CelesTrak GP",
  cache_hit: true,
  stale: false,
  count: 1,
  satellites: [
    {
      OBJECT_NAME: "SENTINEL-1A",
      OBJECT_ID: "2014-016A",
      EPOCH: new Date().toISOString().slice(0, 19),
      MEAN_MOTION: 14.591982,
      ECCENTRICITY: 0.000138,
      INCLINATION: 98.1818,
      RA_OF_ASC_NODE: 325.4,
      ARG_OF_PERICENTER: 90.0,
      MEAN_ANOMALY: 120.0,
      NORAD_CAT_ID: 39634,
      BSTAR: 0.00021,
      MEAN_MOTION_DOT: 0.000003,
    },
  ],
};

function installMockSpatialBridge(
  calls: {
    analyzed: number;
    orbitsLoaded: number;
    overlaysFetched: string[];
  },
  overlayLoader?: (overlayId: string) => Promise<SarDistortionAnalysisResult | null>
) {
  const base = selectDesktopShellBridge({});
  base.application.spatial = {
    fetchTile: async () => ({ content_type: "image/png", data_base64: "", cache_hit: true }),
    orbitCatalog: async () => {
      calls.orbitsLoaded += 1;
      return SAMPLE_ORBITS;
    },
    analyzeSarDistortion: async () => {
      calls.analyzed += 1;
      return SAMPLE_DISTORTION;
    },
    getOverlay: async (overlayId: string) => {
      calls.overlaysFetched.push(overlayId);
      if (overlayLoader) return overlayLoader(overlayId);
      return { ...SAMPLE_DISTORTION, overlay_id: overlayId };
    },
    opticalAoiCloudCheck: async () => ({
      ok: true,
      collection: "sentinel-2-l2a",
      item_id: "test-scene",
      bbox: [102.05, 29.55, 102.25, 29.75],
      clear_pct: 92,
      cloud_pct: 4,
      cirrus_pct: 1,
      shadow_pct: 3,
      nodata_pct: 0,
      valid_cells: 4096,
      total_cells: 4096,
      verdict: "清晰可用",
      summary_zh: "清晰像素 92%",
    }),
  };
  registerTestDesktopShellBridge(base);
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  resetSpatialGlobeBusForTest();
});

test("SpatialGlobeWorkbench renders Showcase Stage controls, scenes/thematic layers, SAR distortion + swipe curtain, orbit timeline, Co-Pilot autoSend, and bus commands", async () => {
  const calls = { analyzed: 0, orbitsLoaded: 0, overlaysFetched: [] as string[] };
  installMockSpatialBridge(calls);

  const agentCalls: Array<{
    prompt: string;
    autoSend?: boolean;
    context?: { label: string; geometry: Record<string, unknown>; aoi: { west: number; south: number; east: number; north: number } };
  }> = [];
  const searchOrbits: Array<string | null | undefined> = [];
  const selectedSceneIds: Array<string | null> = [];

  const sampleScenes = [
    {
      scene_id: "S1A_IW_SLC_DIEXI_001",
      platform: "Sentinel-1A",
      orbit_direction: "descending" as const,
      acquisition_datetime: "2026-10-15T11:02:14Z",
      footprint_bbox: { west: 103.58, south: 32.02, east: 103.8, north: 32.14, crs: "EPSG:4326" },
      assets: [{ role: "thumbnail", href: FAKE_PNG, type: "image/png" }],
    },
  ];

  const { container, getByTestId, queryByTestId } = render(
    <I18nProvider>
      <SpatialGlobeWorkbench
        workingAoi={null}
        scenes={sampleScenes}
        selectedSceneId="S1A_IW_SLC_DIEXI_001"
        onSelectScene={(sid) => selectedSceneIds.push(sid)}
        geodataRasterOverlay={{
          id: "gee-ndvi-diexi",
          label: "NDVI Index",
          previewDataUrl: FAKE_PNG,
          bbox: { west: 103.56, south: 32.0, east: 103.82, north: 32.16, crs: "EPSG:4326" },
        }}
        onOpenWorkbenchSearch={(orbit) => searchOrbits.push(orbit)}
        onAskAgent={(prompt, opts) =>
          agentCalls.push({ prompt, autoSend: opts?.autoSend, context: opts?.context })
        }
      />
    </I18nProvider>,
  );

  // Zero native <select> elements per DESIGN.md
  assert.equal(container.querySelectorAll("select").length, 0);
  // Default scenario renders when workingAoi is null
  assert.match(getByTestId("globe-active-aoi-label").textContent ?? "", /叠溪峡谷/);
  assert.ok(getByTestId("spatial-globe-fallback"));
  assert.ok(getByTestId("globe-telemetry-bar"));
  assert.ok(getByTestId("globe-timeline-bar"));

  // Instant offline constellation snapshot & Day/Night toggle active on load
  const satToggle = getByTestId("globe-satellites-toggle-btn");
  assert.equal(satToggle.getAttribute("aria-pressed"), "true");
  const dayNightToggle = getByTestId("globe-daynight-toggle-btn");
  assert.equal(dayNightToggle.getAttribute("aria-pressed"), "true");
  fireEvent.click(dayNightToggle);
  assert.equal(dayNightToggle.getAttribute("aria-pressed"), "false");

  // Orbit drag + 360 tour + cinema mode toggles
  const orbitDragBtn = getByTestId("globe-orbit-drag-btn");
  assert.equal(orbitDragBtn.getAttribute("aria-pressed"), "false");
  fireEvent.click(orbitDragBtn);
  assert.equal(orbitDragBtn.getAttribute("aria-pressed"), "true");

  const tourBtn = getByTestId("globe-orbit-tour-btn");
  assert.equal(tourBtn.getAttribute("aria-pressed"), "false");
  fireEvent.click(tourBtn);
  assert.equal(tourBtn.getAttribute("aria-pressed"), "true");

  fireEvent.click(getByTestId("globe-cinema-toggle-btn"));
  assert.equal(queryByTestId("globe-floating-dock"), null);
  fireEvent.click(getByTestId("globe-cinema-toggle-btn"));
  assert.ok(getByTestId("globe-floating-dock"));

  // Run SAR distortion calculation + curtain swipe handle
  await act(async () => {
    fireEvent.click(getByTestId("globe-run-distortion-btn"));
  });

  assert.equal(calls.analyzed, 1);
  const resultsEl = getByTestId("globe-distortion-results");
  assert.match(resultsEl.textContent ?? "", /推荐降轨/);
  assert.match(resultsEl.textContent ?? "", /86\.5%/);

  fireEvent.click(getByTestId("globe-pushbroom-toggle-btn"));
  assert.ok(getByTestId("globe-pushbroom-line"));

  // Hand off recommendation to search & Agent
  fireEvent.click(getByTestId("globe-search-orbit-btn"));
  assert.deepEqual(searchOrbits, ["descending"]);

  fireEvent.click(getByTestId("globe-ask-agent-distortion-btn"));
  assert.equal(agentCalls.length, 1);
  assert.match(agentCalls[0].prompt, /sar-dist-test-1/);
  assert.equal(agentCalls[0].context?.label, "102.05, 29.55");
  assert.deepEqual(agentCalls[0].context?.aoi, {
    west: 102.05,
    south: 29.55,
    east: 102.25,
    north: 29.75,
    crs: "EPSG:4326",
  });

  // Switch to Layers tab: scene footprints, annotations, layer toggles
  fireEvent.click(getByTestId("globe-tab-layers"));
  const scenesList = getByTestId("globe-stage-scenes-list");
  assert.match(scenesList.textContent ?? "", /S1A_IW_SLC_DIEXI_001/);
  const sceneBtn = scenesList.querySelector("button");
  assert.ok(sceneBtn);
  fireEvent.click(sceneBtn);
  assert.deepEqual(selectedSceneIds, ["S1A_IW_SLC_DIEXI_001"]);
  fireEvent.click(getByTestId("globe-layer-footprints-toggle"));
  assert.match(getByTestId("globe-annotations-list").textContent ?? "", /新磨村滑坡体参考区/);

  // Switch to Orbit Passes tab: instant offline passes already visible before sync click
  fireEvent.click(getByTestId("globe-tab-passes"));
  const passesListBeforeSync = getByTestId("globe-passes-list");
  assert.ok((passesListBeforeSync.children?.length ?? 0) > 0, "offline snapshot must populate passes immediately");
  const firstPassCard = passesListBeforeSync.firstElementChild;
  assert.ok(firstPassCard);
  fireEvent.click(firstPassCard);

  // Clicking a pass/satellite opens the telemetry & follow detail card
  const satCard = getByTestId("globe-sat-detail-card");
  assert.match(satCard.textContent ?? "", /km\/s/);
  const followBtn = getByTestId("globe-sat-follow-btn");
  assert.equal(followBtn.getAttribute("aria-pressed"), "false");
  fireEvent.click(followBtn);
  assert.equal(followBtn.getAttribute("aria-pressed"), "true");
  fireEvent.click(getByTestId("globe-sat-ask-agent-btn"));
  assert.equal(agentCalls.length, 2);
  assert.equal(agentCalls[1].autoSend, true);

  await act(async () => {
    fireEvent.click(getByTestId("globe-sync-catalog-btn"));
  });
  assert.ok(calls.orbitsLoaded >= 1);
  assert.match(getByTestId("globe-passes-list").textContent ?? "", /Sentinel-1|SENTINEL-1A/);

  const playBtn = getByTestId("globe-timeline-play-btn");
  assert.equal(playBtn.getAttribute("aria-pressed"), "false");
  fireEvent.click(playBtn);
  assert.equal(playBtn.getAttribute("aria-pressed"), "true");

  // Stage Co-Pilot bar dispatches with autoSend: true
  const cmdInput = getByTestId("globe-agent-command-input") as HTMLInputElement;
  fireEvent.change(cmdInput, { target: { value: "评估升轨与降轨在叠溪峡谷的叠掩比例并高亮风险点" } });
  fireEvent.click(getByTestId("globe-agent-command-send"));
  assert.equal(agentCalls.length, 3);
  assert.equal(agentCalls[2].autoSend, true);
  assert.match(agentCalls[2].prompt, /叠掩比例/);

  // Inbound Agent set_view (with zoom, orbitTour, simTimeMs, annotations) & attach_overlay
  await act(async () => {
    publishSpatialGlobeCommand({
      type: "set_view",
      zoom: 12.2,
      orbitTour: true,
      simTimeMs: Date.parse("2026-10-16T00:00:00Z"),
      annotations: [
        {
          lng: 103.71,
          lat: 32.06,
          title: "AI 识别滑坡前缘",
          detail: "升轨叠掩重，建议降轨复测",
          category: "hazard",
        },
      ],
    });
    publishSpatialGlobeCommand({
      type: "attach_overlay",
      overlayId: "sar-dist-from-agent",
    });
  });

  assert.match(getByTestId("globe-timeline-bar").textContent ?? "", /2026-10-16 00:00:00 UTC/);
  fireEvent.click(getByTestId("globe-timeline-live-btn"));
  assert.doesNotMatch(getByTestId("globe-timeline-bar").textContent ?? "", /2026-10-16 00:00:00 UTC/);

  fireEvent.click(getByTestId("globe-tab-layers"));
  assert.match(getByTestId("globe-annotations-list").textContent ?? "", /AI 识别滑坡前缘/);
  assert.deepEqual(calls.overlaysFetched, ["sar-dist-from-agent"]);

  await act(async () => {
    publishSpatialGlobeCommand({ type: "set_view", annotations: [] });
  });
  assert.doesNotMatch(getByTestId("globe-annotations-list").textContent ?? "", /AI 识别滑坡前缘/);
});

test("SpatialGlobeWorkbench discards a slow overlay response after a newer overlay command", async () => {
  const calls = { analyzed: 0, orbitsLoaded: 0, overlaysFetched: [] as string[] };
  const pending = new Map<string, (result: SarDistortionAnalysisResult | null) => void>();
  installMockSpatialBridge(calls, (overlayId) => {
    return new Promise((resolve) => pending.set(overlayId, resolve));
  });
  const { getByTestId } = render(
    <I18nProvider>
      <SpatialGlobeWorkbench workingAoi={null} agentSessionId="sess-overlay-race" />
    </I18nProvider>
  );

  await act(async () => {
    publishSpatialGlobeCommand({
      type: "attach_overlay",
      sessionId: "sess-overlay-race",
      overlayId: "overlay-a",
    });
    publishSpatialGlobeCommand({
      type: "attach_overlay",
      sessionId: "sess-overlay-race",
      overlayId: "overlay-b",
    });
  });
  await waitFor(() => assert.equal(pending.size, 2));
  await act(async () => {
    pending.get("overlay-b")?.({
      ...SAMPLE_DISTORTION,
      overlay_id: "overlay-b",
      summary_zh: "newer overlay B",
    });
  });
  assert.match(getByTestId("globe-distortion-results").textContent ?? "", /newer overlay B/);
  await act(async () => {
    pending.get("overlay-a")?.({
      ...SAMPLE_DISTORTION,
      overlay_id: "overlay-a",
      summary_zh: "stale overlay A",
    });
  });
  assert.doesNotMatch(getByTestId("globe-distortion-results").textContent ?? "", /stale overlay A/);
});

test("SpatialGlobeWorkbench keeps a delayed overlay response valid across its own AOI transition", async () => {
  const calls = { analyzed: 0, orbitsLoaded: 0, overlaysFetched: [] as string[] };
  let resolveOverlay: ((result: SarDistortionAnalysisResult | null) => void) | null = null;
  installMockSpatialBridge(calls, () =>
    new Promise((resolve) => {
      resolveOverlay = resolve;
    }),
  );
  const { getByTestId } = render(
    <I18nProvider>
      <SpatialGlobeWorkbench workingAoi={null} agentSessionId="sess-overlay-aoi" />
    </I18nProvider>,
  );
  const overlayBbox: [number, number, number, number] = [103.5, 30.25, 103.75, 30.5];

  await act(async () => {
    publishSpatialGlobeCommand({
      type: "attach_overlay",
      sessionId: "sess-overlay-aoi",
      overlayId: "overlay-new-aoi",
      bbox: overlayBbox,
    });
  });
  await waitFor(() => assert.equal(calls.overlaysFetched.length, 1));
  assert.match(getByTestId("globe-active-aoi-label").textContent ?? "", /103\.50, 30\.25/);

  await act(async () => {
    resolveOverlay?.({
      ...SAMPLE_DISTORTION,
      overlay_id: "overlay-new-aoi",
      bbox: overlayBbox,
      summary_zh: "delayed overlay for new AOI",
    });
  });
  assert.match(getByTestId("globe-distortion-results").textContent ?? "", /delayed overlay for new AOI/);
  assert.match(getByTestId("globe-active-aoi-label").textContent ?? "", /103\.50, 30\.25/);
});

test("SpatialGlobeWorkbench discards a delayed overlay after the AOI changes elsewhere", async () => {
  const calls = { analyzed: 0, orbitsLoaded: 0, overlaysFetched: [] as string[] };
  let resolveOverlay: ((result: SarDistortionAnalysisResult | null) => void) | null = null;
  installMockSpatialBridge(calls, () =>
    new Promise((resolve) => {
      resolveOverlay = resolve;
    }),
  );
  const { getByTestId, queryByTestId } = render(
    <I18nProvider>
      <SpatialGlobeWorkbench workingAoi={null} agentSessionId="sess-overlay-stale-aoi" />
    </I18nProvider>,
  );

  await act(async () => {
    publishSpatialGlobeCommand({
      type: "attach_overlay",
      sessionId: "sess-overlay-stale-aoi",
      overlayId: "overlay-old-aoi",
      bbox: [103.5, 30.25, 103.75, 30.5],
    });
  });
  await waitFor(() => assert.equal(calls.overlaysFetched.length, 1));
  await act(async () => {
    publishSpatialGlobeCommand({
      type: "set_view",
      sessionId: "sess-overlay-stale-aoi",
      bbox: [104.0, 31.0, 104.25, 31.25],
    });
  });
  await act(async () => {
    resolveOverlay?.({
      ...SAMPLE_DISTORTION,
      overlay_id: "overlay-old-aoi",
      bbox: [103.5, 30.25, 103.75, 30.5],
      summary_zh: "stale overlay for old AOI",
    });
  });

  assert.equal(queryByTestId("globe-distortion-results"), null);
  assert.match(getByTestId("globe-active-aoi-label").textContent ?? "", /104\.00, 31\.00/);
});

test("SpatialGlobeWorkbench preserves an in-flight overlay when set_view repeats the same bbox", async () => {
  const calls = { analyzed: 0, orbitsLoaded: 0, overlaysFetched: [] as string[] };
  let resolveOverlay: ((result: SarDistortionAnalysisResult | null) => void) | null = null;
  installMockSpatialBridge(calls, () =>
    new Promise((resolve) => {
      resolveOverlay = resolve;
    }),
  );
  const { getByTestId } = render(
    <I18nProvider>
      <SpatialGlobeWorkbench workingAoi={null} agentSessionId="sess-overlay-repeat-view" />
    </I18nProvider>
  );
  const bbox = SAMPLE_DISTORTION.bbox;
  await act(async () => {
    publishSpatialWorkspacePayload(
      { action: "spatial_overlay", overlay_id: "overlay-repeat", bbox },
      false,
      { sessionId: "sess-overlay-repeat-view" }
    );
    publishSpatialWorkspacePayload(
      { action: "set_globe_view", bbox },
      true,
      { sessionId: "sess-overlay-repeat-view" }
    );
  });
  await waitFor(() => assert.equal(calls.overlaysFetched.length, 1));
  await act(async () => {
    resolveOverlay?.({
      ...SAMPLE_DISTORTION,
      overlay_id: "overlay-repeat",
      bbox,
      summary_zh: "overlay survives repeated set_view",
    });
  });
  assert.match(getByTestId("globe-distortion-results").textContent ?? "", /overlay survives repeated set_view/);
});

test("SpatialGlobeWorkbench accepts an immediately resolved overlay for its own AOI transition", async () => {
  const calls = { analyzed: 0, orbitsLoaded: 0, overlaysFetched: [] as string[] };
  installMockSpatialBridge(calls);
  const { getByTestId } = render(
    <I18nProvider>
      <SpatialGlobeWorkbench workingAoi={null} agentSessionId="sess-overlay-immediate" />
    </I18nProvider>
  );
  await act(async () => {
    publishSpatialGlobeCommand({
      type: "attach_overlay",
      sessionId: "sess-overlay-immediate",
      overlayId: "overlay-immediate",
      bbox: SAMPLE_DISTORTION.bbox,
    });
  });
  assert.match(getByTestId("globe-distortion-results").textContent ?? "", /推荐降轨/);
  assert.match(getByTestId("globe-active-aoi-label").textContent ?? "", /102\.05, 29\.55/);
});

test("SpatialGlobeWorkbench rejects an old overlay resolved in the same batch as a newer set_view", async () => {
  const calls = { analyzed: 0, orbitsLoaded: 0, overlaysFetched: [] as string[] };
  let resolveOverlay: ((result: SarDistortionAnalysisResult | null) => void) | null = null;
  installMockSpatialBridge(calls, () =>
    new Promise((resolve) => {
      resolveOverlay = resolve;
    }),
  );
  const { getByTestId, queryByTestId } = render(
    <I18nProvider>
      <SpatialGlobeWorkbench workingAoi={null} agentSessionId="sess-overlay-same-batch" />
    </I18nProvider>
  );
  await act(async () => {
    publishSpatialGlobeCommand({
      type: "attach_overlay",
      sessionId: "sess-overlay-same-batch",
      overlayId: "overlay-old",
      bbox: [103.5, 30.25, 103.75, 30.5],
    });
  });
  await waitFor(() => assert.equal(calls.overlaysFetched.length, 1));
  await act(async () => {
    publishSpatialGlobeCommand({
      type: "set_view",
      sessionId: "sess-overlay-same-batch",
      bbox: [104.0, 31.0, 104.25, 31.25],
    });
    resolveOverlay?.({
      ...SAMPLE_DISTORTION,
      overlay_id: "overlay-old",
      bbox: [103.5, 30.25, 103.75, 30.5],
      summary_zh: "STALE_OLD",
    });
  });
  assert.equal(queryByTestId("globe-distortion-results"), null);
  assert.match(getByTestId("globe-active-aoi-label").textContent ?? "", /104\.00, 31\.00/);
});

test("SpatialGlobeWorkbench restores only the active Agent session annotations and clears session overlays", async () => {
  installMockSpatialBridge({ analyzed: 0, orbitsLoaded: 0, overlaysFetched: [] });
  const view = render(
    <I18nProvider>
      <SpatialGlobeWorkbench workingAoi={null} agentSessionId="session-a" />
    </I18nProvider>
  );
  fireEvent.click(view.getByTestId("globe-tab-layers"));
  await act(async () => {
    publishSpatialGlobeCommand({
      type: "set_view",
      sessionId: "session-a",
      annotations: [{ lng: 102.0, lat: 29.5, title: "session A pin" }],
    });
    publishSpatialGlobeCommand({
      type: "set_view",
      sessionId: "session-b",
      annotations: [{ lng: 103.0, lat: 30.5, title: "session B pin" }],
    });
  });
  assert.match(view.getByTestId("globe-annotations-list").textContent ?? "", /session A pin/);
  assert.doesNotMatch(view.getByTestId("globe-annotations-list").textContent ?? "", /session B pin/);

  view.rerender(
    <I18nProvider>
      <SpatialGlobeWorkbench workingAoi={null} agentSessionId="session-b" />
    </I18nProvider>
  );
  await waitFor(() =>
    assert.match(view.getByTestId("globe-annotations-list").textContent ?? "", /session B pin/)
  );
  assert.doesNotMatch(view.getByTestId("globe-annotations-list").textContent ?? "", /session A pin/);
});
