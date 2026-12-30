import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { render, cleanup } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import { MiddleTruncateText } from "../ui/MiddleTruncateText";
import {
  ScenePopup,
  PROVIDER_TO_XYZ_DOWNLOAD_SOURCE,
  extractPolygonGeometryFromGeoJson,
  isSarTrackScene,
} from "../WorkbenchMap";
import { AgentPlanCard } from "./AgentPlanCard";
import type { SceneRow } from "../../lib/bridge";

test.afterEach(() => {
  cleanup();
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
  setCurrentLocale("zh-CN");
});

test("P1-1 interaction: MiddleTruncateText renders overflow-hidden root and clipped tail span", () => {
  const view = render(
    <MiddleTruncateText text="S2A_MSIL2A_20250615T030541_N0511_R075_T49RGP_20250615T071255.SAFE" />,
  );
  const root = view.container.firstElementChild as HTMLElement | null;
  assert.ok(root, "MiddleTruncateText root should render");
  assert.ok(root.className.includes("overflow-hidden"), "root must include overflow-hidden");
  const spans = root.querySelectorAll("span");
  assert.equal(spans.length, 2);
  assert.ok(spans[1].className.includes("max-w-full"), "tail span must include max-w-full");
  assert.ok(spans[1].className.includes("truncate"), "tail span must include truncate");
});

test("P1-2 runtime: extractPolygonGeometryFromGeoJson preserves Polygon/MultiPolygon and returns null for Point", () => {
  const polyFc = {
    type: "FeatureCollection",
    features: [
      {
        type: "Feature",
        properties: { name: "basin" },
        geometry: {
          type: "Polygon",
          coordinates: [
            [
              [103.5, 31.2],
              [104.2, 31.2],
              [104.0, 31.8],
              [103.5, 31.2],
            ],
          ],
        },
      },
    ],
  };
  const extracted = extractPolygonGeometryFromGeoJson(polyFc);
  assert.ok(extracted, "should extract polygon from FeatureCollection");
  assert.equal(extracted.geometry.type, "Polygon");
  assert.deepEqual(extracted.bbox, {
    west: 103.5,
    south: 31.2,
    east: 104.2,
    north: 31.8,
    crs: "EPSG:4326",
  });

  const multiPolyFc = {
    type: "FeatureCollection",
    features: [
      {
        type: "Feature",
        geometry: {
          type: "Polygon",
          coordinates: [[[100, 30], [101, 30], [101, 31], [100, 30]]],
        },
      },
      {
        type: "Feature",
        geometry: {
          type: "Polygon",
          coordinates: [[[102, 32], [103, 32], [103, 33], [102, 32]]],
        },
      },
    ],
  };
  const multi = extractPolygonGeometryFromGeoJson(multiPolyFc);
  assert.ok(multi);
  assert.equal(multi.geometry.type, "MultiPolygon");

  const pointOnly = {
    type: "FeatureCollection",
    features: [{ type: "Feature", geometry: { type: "Point", coordinates: [103.5, 31.2] } }],
  };
  assert.equal(extractPolygonGeometryFromGeoJson(pointOnly), null);
});

test("P1-3 runtime: 6 scientific basemaps mapped in PROVIDER_TO_XYZ_DOWNLOAD_SOURCE", () => {
  assert.equal(PROVIDER_TO_XYZ_DOWNLOAD_SOURCE.arcgisHillshade, "arcgis_hillshade");
  assert.equal(PROVIDER_TO_XYZ_DOWNLOAD_SOURCE.arcgisHillshadeDark, "arcgis_hillshade_dark");
  assert.equal(PROVIDER_TO_XYZ_DOWNLOAD_SOURCE.arcgisLightGray, "arcgis_light_gray");
  assert.equal(PROVIDER_TO_XYZ_DOWNLOAD_SOURCE.arcgisDarkGray, "arcgis_dark_gray");
  assert.equal(PROVIDER_TO_XYZ_DOWNLOAD_SOURCE.arcgisOcean, "arcgis_ocean");
  assert.equal(PROVIDER_TO_XYZ_DOWNLOAD_SOURCE.eoxBlackMarble, "eox_black_marble");
});

test("P1-4 interaction: AgentPlanCard renders localized English and Japanese labels without hardcoded Chinese", () => {
  const planItem = {
    kind: "plan_card" as const,
    plan_id: "plan-1",
    run_id: "run-1",
    approval: { level: "auto", mode: "auto" },
    auto_executed: true,
    steps: [
      {
        tool_id: "search_catalog",
        label_zh: "检索多源遥感目录",
        status: "done",
        disclosure: null,
      },
    ],
  } as Parameters<typeof AgentPlanCard>[0]["item"];

  for (const locale of ["en", "ja"] as const) {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, locale);
    setCurrentLocale(locale);
    const view = render(
      <I18nProvider>
        <AgentPlanCard item={planItem} />
      </I18nProvider>,
    );
    const card = view.container.querySelector('[data-testid="eo-plan-card"]') as HTMLElement | null;
    assert.ok(card);
    assert.notEqual(card.getAttribute("aria-label"), "计划卡");
    assert.ok(!card.textContent?.includes("已自动执行"), `${locale} must not render 已自动执行`);
    assert.ok(!card.textContent?.includes("步)"), `${locale} must not render Chinese 步)`);
    assert.ok(!card.textContent?.includes("检索多源遥感目录"), `${locale} must not render label_zh`);
    cleanup();
  }
});

test("P1-5 interaction: ScenePopup uses same-frame wording for SAR and overlapping-scenes wording for Sentinel-2", () => {
  const s1Scene = {
    scene_id: "S1A_IW_SLC__1SDV_20250601",
    platform: "Sentinel-1A",
    dataset: "Sentinel-1",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: "2025-06-01T10:00:00Z",
    absolute_orbit: 50000,
    relative_orbit: 128,
    path: null,
    frame: 100,
    orbit_direction: "ASCENDING",
  } as SceneRow;

  const s2Scene = {
    scene_id: "S2A_MSIL2A_20250615T030541_N0511_R075_T49RGP",
    platform: "Sentinel-2A",
    dataset: "Sentinel-2 L2A",
    product_type: "S2MSI2A",
    beam_mode: "",
    polarization: "",
    acquisition_datetime: "2025-06-15T03:05:41Z",
    absolute_orbit: 52000,
    relative_orbit: 75,
    path: null,
    frame: null,
    orbit_direction: "DESCENDING",
  } as SceneRow;

  assert.equal(isSarTrackScene(s1Scene), true);
  assert.equal(isSarTrackScene(s2Scene), false);

  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  setCurrentLocale("en");
  const s1View = render(
    <I18nProvider>
      <ScenePopup scene={s1Scene} index={0} stackSize={3} />
    </I18nProvider>,
  );
  assert.ok(s1View.container.textContent?.includes("same-frame stack"));
  assert.ok(s1View.container.textContent?.includes("Track"));
  cleanup();

  const s2View = render(
    <I18nProvider>
      <ScenePopup scene={s2Scene} index={0} stackSize={3} />
    </I18nProvider>,
  );
  assert.ok(s2View.container.textContent?.includes("Overlapping scenes (3)"));
  assert.ok(s2View.container.textContent?.includes("Relative orbit"));
  assert.ok(!s2View.container.textContent?.includes("Track"));
});
