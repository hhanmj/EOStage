import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import React from "react";
import { act } from "@testing-library/react";
import { render, cleanup, fireEvent } from "../../test-utils/render-harness";
import { I18nProvider, setCurrentLocale } from "../../i18n";
import { resolveAgentToolDisplayName } from "../../shell/api/agentLogic";
import { resolveToolSemanticMeta } from "./agent/agentToolSemantics";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "../../lib/desktopShellBridge";
import { unifiedMapLayerStore } from "../../lib/mapLayers/unifiedMapLayerStore";
import { convertGeoJsonToLeafletPrimitives } from "../../lib/geoVectorClient";
import { GeoVectorArtifactCard } from "./GeoVectorArtifactCard";
import { GisLayerManagerPanel } from "../map/GisLayerManagerPanel";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

const SAMPLE_PNG_DATA_URL =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

test.afterEach(() => {
  cleanup();
  unifiedMapLayerStore.resetForTest();
  clearTestDesktopShellBridge();
  setCurrentLocale("zh-CN");
});

async function settle(ms = 30) {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, ms));
  });
}

test("1. convertGeoJsonToLeafletPrimitives swaps [lng, lat] to [lat, lng] with exterior + hole rings", () => {
  const prims = convertGeoJsonToLeafletPrimitives(
    {
      type: "FeatureCollection",
      features: [
        {
          type: "Feature",
          geometry: {
            type: "Polygon",
            coordinates: [
              [
                [117.1, 31.8],
                [117.2, 31.8],
                [117.2, 31.9],
                [117.1, 31.9],
                [117.1, 31.8],
              ],
              [
                [117.12, 31.82],
                [117.14, 31.82],
                [117.14, 31.84],
                [117.12, 31.84],
                [117.12, 31.82],
              ],
            ],
          },
          properties: { id: "p1", label: "water", area_m2: 12500.5, confidence: 0.92 },
        },
        {
          type: "Feature",
          geometry: {
            type: "LineString",
            coordinates: [
              [117.11, 31.81],
              [117.19, 31.88],
            ],
          },
          properties: { id: "l1", label: "road", length_m: 840.2 },
        },
        {
          type: "Feature",
          geometry: {
            type: "Point",
            coordinates: [117.15, 31.85],
          },
          properties: { id: "pt1", label: "vessel", confidence: 0.87 },
        },
      ],
    },
    "test-layer"
  );

  assert.equal(prims.polygons.length, 1);
  assert.equal(prims.polygons[0].positions.length, 2, "exterior + 1 hole ring preserved");
  assert.deepEqual(prims.polygons[0].positions[0][0], [31.8, 117.1]);
  assert.deepEqual(prims.polygons[0].positions[1][0], [31.82, 117.12]);
  assert.ok(prims.polygons[0].tooltipText.includes("water"));
  assert.ok(prims.polygons[0].tooltipText.includes("12500.5 m²"));

  assert.equal(prims.lines.length, 1);
  assert.deepEqual(prims.lines[0].positions[0], [31.81, 117.11]);

  assert.equal(prims.points.length, 1);
  assert.deepEqual(prims.points[0].center, [31.85, 117.15]);
});

test("2. GeoVectorArtifactCard renders tile-cap preflight warning when confirm_required=true", async () => {
  registerTestDesktopShellBridge({
    application: {
      openGeodataQuery: async () => ({
        ok: true,
        job_id: "gv-cap-1",
        status: "confirm_required",
        target_profile: "buildings",
        crs: "EPSG:32650",
        metric_crs: "EPSG:32650",
        wgs84_bbox: [117.1, 31.8, 117.2, 31.9],
        native_gsd_m: 1.0,
        effective_preview_gsd_m: 4.0,
        tile_count: 36,
        auto_tile_cap: 16,
        confirm_required: true,
        known_limitations: ["10 m 级影像仅可识别大型团块"],
        overview_data_url: null,
        qa_overlay_data_url: null,
        boundaries_geojson: null,
        features_geojson_4326: null,
        manifest: null,
        output_files: [],
      }),
    } as any,
  });

  const view = render(
    <I18nProvider>
      <GeoVectorArtifactCard
        toolId="geo_vector_prepare"
        summary={{
          job_id: "gv-cap-1",
          status: "confirm_required",
          confirm_required: true,
          tile_count: 36,
          auto_tile_cap: 16,
          crs: "EPSG:32650",
        }}
      />
    </I18nProvider>
  );
  await settle();

  const capWarning = view.queryByTestId("geo-vector-tile-cap-warning");
  assert.ok(capWarning !== null);
  assert.ok(capWarning.textContent?.includes("36"));
  assert.ok(capWarning.textContent?.includes("16"));
  assert.ok(view.queryByTestId("geo-vector-push-map-btn") === null);
});

test("3. GeoVectorArtifactCard displays unverified badge, QA overlay, pushes vector layer to map, and excludes pure vectors from swipe", async () => {
  const capturedQueries: Array<Record<string, unknown>> = [];
  let viewedOnMap = false;

  registerTestDesktopShellBridge({
    application: {
      openGeodataQuery: async (req: any) => {
        capturedQueries.push(req);
        return {
          ok: true,
          job_id: "gv-e2e-42",
          status: "candidate_unverified",
          target_profile: "fields_water",
          crs: "EPSG:4326",
          metric_crs: "EPSG:32650",
          wgs84_bbox: [117.1, 31.8, 117.12, 31.82],
          native_gsd_m: 1.0,
          effective_preview_gsd_m: 1.5,
          tile_count: 4,
          auto_tile_cap: 16,
          confirm_required: false,
          known_limitations: ["细小沟渠边界需结合 QA 叠加图人工复核。"],
          overview_data_url: SAMPLE_PNG_DATA_URL,
          qa_overlay_data_url: SAMPLE_PNG_DATA_URL,
          features_geojson_4326: {
            type: "FeatureCollection",
            features: [
              {
                type: "Feature",
                geometry: {
                  type: "Polygon",
                  coordinates: [
                    [
                      [117.102, 31.802],
                      [117.11, 31.802],
                      [117.11, 31.81],
                      [117.102, 31.81],
                      [117.102, 31.802],
                    ],
                  ],
                },
                properties: { id: "pond-1", label: "water", area_m2: 68000, confidence: 0.91 },
              },
            ],
          },
          boundaries_geojson: null,
          manifest: {
            feature_counts: { polygons: 1, lines: 0, points: 0, total: 1 },
            stitched_seam_merges: 1,
            output_files: ["polygons_4326.geojson", "boundaries_4326.geojson", "qa_overlay.png"],
          },
          output_files: ["polygons_4326.geojson", "boundaries_4326.geojson", "qa_overlay.png"],
        };
      },
    } as any,
  });

  const view = render(
    <I18nProvider>
      <GeoVectorArtifactCard
        toolId="geo_vector_vectorize"
        sessionId="sess-vec"
        eventSeq={14}
        runId="run-vec"
        summary={{
          job_id: "gv-e2e-42",
          status: "candidate_unverified",
          crs: "EPSG:4326",
          metric_crs: "EPSG:32650",
          feature_counts: { polygons: 1, lines: 0, points: 0, total: 1 },
        }}
        onViewOnMap={() => {
          viewedOnMap = true;
        }}
      />
    </I18nProvider>
  );
  await settle();

  assert.equal(capturedQueries.length, 1);
  assert.equal(capturedQueries[0].dataset, "geo_vector_artifact_get");
  assert.equal(capturedQueries[0].keyword, "gv-e2e-42");

  const badge = view.getByTestId("geo-vector-status-badge");
  assert.ok(badge.textContent?.includes("待人工复核"));
  const img = view.getByTestId("geo-vector-qa-preview-img") as HTMLImageElement;
  assert.ok(img.src.startsWith("data:image/png;base64,"));

  const pushBtn = view.getByTestId("geo-vector-push-map-btn") as HTMLButtonElement;
  assert.equal(pushBtn.disabled, false);
  fireEvent.click(pushBtn);
  assert.equal(viewedOnMap, true);

  const ws = unifiedMapLayerStore.getWorkspaceSnapshot("manual");
  assert.equal(ws.orderedLayerIds.length, 1);
  assert.equal(ws.orderedLayerIds[0], "geo-vector:gv-e2e-42");
  const geoLayer = ws.layersById["geo-vector:gv-e2e-42"];
  assert.ok(geoLayer);
  assert.equal(geoLayer.origin, "geo_compute");
  assert.equal(geoLayer.payload.renderKind, "geojson_vector");
  assert.equal(geoLayer.swipeEligible, false);
  assert.equal(geoLayer.provenance.agentTurnSeq, 14);

  // Add one raster layer alongside the pure vector layer -> panel must NOT expose swipe controls on vector layer
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "raster-1",
    origin: "gee_cloud",
    renderKind: "cog_image",
    title: "NDVI Raster",
    bbox: [117.1, 31.8, 117.12, 31.82],
    payload: {
      renderKind: "cog_image",
      imageUrl: SAMPLE_PNG_DATA_URL,
      bounds: [117.1, 31.8, 117.12, 31.82],
    },
  });

  cleanup();
  const hudView = render(
    <I18nProvider>
      <GisLayerManagerPanel workspaceId="manual" swipeSupported={true} />
    </I18nProvider>
  );
  assert.ok(hudView.queryByTestId("gis-layer-row-geo-vector:gv-e2e-42") !== null);
  assert.ok(
    hudView.queryByTestId("gis-layer-swipe-left-geo-vector:gv-e2e-42") === null,
    "pure vector layer must be excluded from raster swipe controls"
  );
});

test("4. Tri-lingual tool display names and semantic metadata cover all three geo_vector tools", () => {
  for (const locale of ["zh-CN", "en", "ja"] as const) {
    setCurrentLocale(locale);
    for (const toolId of [
      "geo_vector_prepare",
      "geo_vector_inspect_tile",
      "geo_vector_vectorize",
    ]) {
      const display = resolveAgentToolDisplayName(toolId);
      assert.ok(display.length > 0 && display !== toolId, `${locale}:${toolId} -> ${display}`);
      const sem = resolveToolSemanticMeta(toolId);
      assert.equal(sem.category, "spatial");
    }
  }
});

test("5. GeoVectorArtifactCard.tsx and MapSwipeCompareHud.tsx comply 100% with Settings Token Rules A-J", () => {
  const targetFiles = ["GeoVectorArtifactCard.tsx", "../map/MapSwipeCompareHud.tsx"];
  const REGEX_A = /\brounded-control\b/g;
  const REGEX_B = /\btext-\[(?:9|10|10\.5|11|11\.5)px\](?![\w-])/g;
  const REGEX_C = /(?:#[0-9A-Fa-f]{6}\b|rounded-\[|shadow-\[|bg-\[#|text-\[#)/g;
  const REGEX_D =
    /(?:(?<![\w-])(?:[a-z0-9-]+:)*(?:(?:bg|text|border|ring|divide|from|to|via|placeholder|outline|fill|stroke)-(?:slate|gray|zinc|neutral|stone|blue|sky|indigo|red|rose|green|emerald|amber|orange|yellow|lime|teal|cyan|violet|purple|pink|fuchsia)-\d[\w\/-]*|bg-white\b|bg-black\b|text-black\b|border-white\b|border-black\b))/g;
  const REGEX_E_TRIGGER = /(?<![\w-])text-white\b/;
  const REGEX_E_ALLOWED = /\b(?:bg-sp-accent-fill|bg-sp-danger-strong)\b/;
  const REGEX_F =
    /(?<![\w-])(?:[a-z0-9-]+:)?(?:rounded-(?:lg|xl|2xl|3xl|md|sm)\b|rounded(?=[\s"'`]))/g;
  const REGEX_G =
    /(?<![\w-])(?:[a-z0-9-]+:)?(?:shadow-(?:sm|md|lg|xl|2xl|inner)\b|shadow(?=[\s"'`]))/g;
  const REGEX_H =
    /(?<=^|[\s:"'-])(?:gap|gap-x|gap-y|p|px|py|pt|pb|pl|pr|m|mx|my|mt|mb|ml|mr|space-x|space-y)-(?:0\.5|1\.5|2\.5|3\.5)\b/g;
  const REGEX_I =
    /(?<![\w-])(?:[a-z0-9-]+:)?font-(?:medium|light|extralight|thin|extrabold|black)\b/g;

  const violations: string[] = [];
  for (const fileName of targetFiles) {
    const targetFile = path.resolve(__dirname, fileName);
    const content = fs.readFileSync(targetFile, "utf8");
    const lines = content.split(/\r?\n/);
    lines.forEach((lineText, idx) => {
      const ln = idx + 1;
      for (const [rule, rx] of [
        ["A", REGEX_A],
        ["B", REGEX_B],
        ["C", REGEX_C],
        ["D", REGEX_D],
        ["F", REGEX_F],
        ["G", REGEX_G],
        ["H", REGEX_H],
        ["I", REGEX_I],
      ] as const) {
        rx.lastIndex = 0;
        let m: RegExpExecArray | null;
        while ((m = rx.exec(lineText)) !== null) {
          violations.push(`${fileName}:${ln} [Rule ${rule}]: ${m[0]}`);
        }
      }
      if (REGEX_E_TRIGGER.test(lineText) && !REGEX_E_ALLOWED.test(lineText)) {
        violations.push(`${fileName}:${ln} [Rule E]: text-white without allowed bg token`);
      }
    });

    const tagRegex = /<(label|input|select|textarea|button)\b/g;
    const sizeRegex = /\btext-(?:xs\b|\[(?:9|10|10\.5|11|11\.5|12)px\](?![\w-]))/g;
    let tm: RegExpExecArray | null;
    while ((tm = tagRegex.exec(content)) !== null) {
      let i = tm.index + tm[0].length;
      let inQuote: string | null = null;
      let braceDepth = 0;
      let tagEnd = -1;
      while (i < content.length) {
        const ch = content[i];
        if (inQuote) {
          if (ch === "\\") {
            i += 2;
            continue;
          }
          if (ch === inQuote) inQuote = null;
        } else {
          if (ch === '"' || ch === "'" || ch === "`") inQuote = ch;
          else if (ch === "{") braceDepth++;
          else if (ch === "}" && braceDepth > 0) braceDepth--;
          else if (ch === ">" && braceDepth === 0) {
            tagEnd = i;
            break;
          }
        }
        i++;
      }
      if (tagEnd !== -1) {
        const tagText = content.slice(tm.index, tagEnd + 1);
        sizeRegex.lastIndex = 0;
        let sm: RegExpExecArray | null;
        while ((sm = sizeRegex.exec(tagText)) !== null) {
          const ln = content.slice(0, tm.index + sm.index).split(/\r?\n/).length;
          violations.push(`${fileName}:${ln} [Rule J]: <${tm[1]} ... ${sm[0]}>`);
        }
      }
    }
  }
  assert.deepEqual(violations, []);
});
