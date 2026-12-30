import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { within } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import {
  ManualConditionsPanel,
  resolveEffectiveDemSourceDatum,
  type ManualConditionsPanelProps,
} from "./ManualConditionsPanel";
import type { SourceDescriptor } from "../../shell/api/types";

test.afterEach(() => cleanup());

const sentinel1: SourceDescriptor = {
  resource_id: "science.sentinel-1.standard.v1",
  group_id: "sentinel-1",
  display_name_zh: "Sentinel-1",
  family: "sar",
  search_mode: "sar",
  filter_schema_id: null,
  filter_schema_revision: null,
  result_cap: 1000,
  accounts: [],
  network_default: "direct",
  availability: "available",
  availability_reason_zh: null,
};

function opticalSource(resourceId: string, schemaId: string): SourceDescriptor {
  return {
    ...sentinel1,
    resource_id: resourceId,
    group_id: resourceId,
    display_name_zh: resourceId,
    family: "optical",
    search_mode: "open_geodata",
    filter_schema_id: schemaId,
  };
}

function panelProps(overrides: Partial<ManualConditionsPanelProps> = {}): ManualConditionsPanelProps {
  return {
    scientificMode: "sar",
    onScientificModeChange: () => {},
    onResetParams: () => {},
    availableSources: [sentinel1],
    activeResourceId: sentinel1.resource_id,
    onSelectSource: () => {},
    productType: "SLC",
    onProductTypeChange: () => {},
    workingAoi: null,
    workingGeometry: null,
    aoiLabel: "",
    onReplaceAoi: async () => {},
    onPreviewAdminGeometry: () => {},
    onImportVectorSuccess: () => {},
    startDate: "2026-01-01",
    endDate: "2026-10-01",
    onStartDateChange: () => {},
    onEndDateChange: () => {},
    orbitDirection: "all",
    onOrbitDirectionChange: () => {},
    relativeOrbit: null,
    onRelativeOrbitChange: () => {},
    frame: null,
    onFrameChange: () => {},
    searching: false,
    onTriggerSearch: () => {},
    ...overrides,
  };
}

function pressed(group: HTMLElement): string[] {
  return within(group)
    .getAllByRole("button")
    .filter((button) => button.getAttribute("aria-pressed") === "true")
    .map((button) => button.getAttribute("aria-label") ?? button.textContent ?? "");
}

test("accessible source selection follows thematic and tile sources absent from legacy SAR/optical options", () => {
  for (const [resource_id, display_name_zh] of [
    ["science.esa.worldcover.v1", "ESA WorldCover"],
    ["auxiliary.xyz-tiles.v1", "XYZ 瓦片"],
  ]) {
    const source = { ...sentinel1, resource_id, display_name_zh, family: "thematic", search_mode: "open_geodata" } as SourceDescriptor;
    const view = render(<ManualConditionsPanel {...panelProps({ availableSources: [sentinel1, source], activeResourceId: resource_id })} />);
    const select = view.container.querySelector("select.sr-only") as HTMLSelectElement;
    assert.equal(select.value, resource_id);
    assert.equal(select.selectedOptions[0]?.textContent, view.getByTestId("data-source-card").querySelector("span")?.textContent);
    view.unmount();
  }
});

test("Sentinel-1 default and historical all-platform state show every chip selected without a restriction", () => {
  for (const platforms of [[], ["Sentinel-1A", "Sentinel-1B", "Sentinel-1C", "Sentinel-1D"]]) {
    const view = render(<ManualConditionsPanel {...panelProps({ platforms })} />);
    const group = view.getByTestId("sar-platform-filter");
    assert.deepEqual(pressed(group), ["Sentinel-1A", "Sentinel-1B", "Sentinel-1C", "Sentinel-1D"]);
    assert.ok(within(group).getByTestId("satellite-platform-info-trigger"));
    view.unmount();
  }
});

test("Sentinel-1 chip toggles emit subsets, restore unrestricted at all-selected, and prevent zero platforms", () => {
  const calls: string[][] = [];
  let platforms: string[] = [];
  const draw = () => (
    <ManualConditionsPanel
      {...panelProps({
        platforms,
        onPlatformsChange: (next) => {
          calls.push(next);
          platforms = next;
          view.rerender(draw());
        },
      })}
    />
  );
  const view = render(draw());
  const group = view.getByTestId("sar-platform-filter");
  const chip = (name: string) => within(group).getByRole("button", { name });

  fireEvent.click(chip("Sentinel-1A"));
  assert.deepEqual(calls.at(-1), ["Sentinel-1B", "Sentinel-1C", "Sentinel-1D"]);
  assert.deepEqual(pressed(group), ["Sentinel-1B", "Sentinel-1C", "Sentinel-1D"]);

  fireEvent.click(chip("Sentinel-1A"));
  assert.deepEqual(calls.at(-1), [], "selecting the final chip restores unrestricted/all");
  assert.equal(pressed(group).length, 4);

  fireEvent.click(chip("Sentinel-1A"));
  fireEvent.click(chip("Sentinel-1B"));
  fireEvent.click(chip("Sentinel-1C"));
  assert.deepEqual(calls.at(-1), ["Sentinel-1D"]);
  fireEvent.click(chip("Sentinel-1D"));
  assert.deepEqual(calls.at(-1), [], "last chip stays selected as unrestricted/all");
  assert.equal(pressed(group).length, 4);
});

test("Satellite info opens on hover and focus and lists retired and operational Sentinel-1 missions", () => {
  const view = render(<ManualConditionsPanel {...panelProps()} />);
  const trigger = view.getByTestId("satellite-platform-info-trigger");
  assert.equal(view.queryByTestId("satellite-platform-info-tooltip"), null);

  fireEvent.mouseEnter(trigger);
  let tooltip = view.getByTestId("satellite-platform-info-tooltip");
  assert.equal(tooltip.getAttribute("role"), "tooltip");
  assert.equal(trigger.getAttribute("aria-describedby"), tooltip.id);
  assert.ok(tooltip.parentElement === document.body, "portal avoids sidebar overflow clipping");
  assert.match(tooltip.textContent ?? "", /S1A|Sentinel-1A/);
  assert.match(tooltip.textContent ?? "", /2014-04 ~ 2026-06/);
  assert.match(tooltip.textContent ?? "", /2016-04 ~ 2021-12/);
  assert.match(tooltip.textContent ?? "", /2024-12 ~ 至今/);
  assert.match(tooltip.textContent ?? "", /2025-11 ~ 至今/);
  assert.match(tooltip.textContent ?? "", /已退役/);
  assert.match(tooltip.textContent ?? "", /在轨运行/);
  fireEvent.mouseLeave(trigger);
  assert.equal(view.queryByTestId("satellite-platform-info-tooltip"), null);

  fireEvent.focus(trigger);
  tooltip = view.getByTestId("satellite-platform-info-tooltip");
  assert.match(tooltip.textContent ?? "", /S1A|Sentinel-1A/);
  fireEvent.keyDown(trigger, { key: "Escape" });
  assert.equal(view.queryByTestId("satellite-platform-info-tooltip"), null);
});

test("Sentinel-2 and Landsat platform chips share the same all-selected and non-empty toggle contract", () => {
  for (const fixture of [
    {
      source: opticalSource("science.sentinel-2.l2a.v1", "search.optical.sentinel-2.l2a.v1"),
      labels: ["Sentinel-2A", "Sentinel-2B", "Sentinel-2C"],
    },
    {
      source: opticalSource("science.landsat.c2-l2.v1", "search.optical.landsat.c2-l2.v1"),
      labels: ["Landsat 4", "Landsat 5", "Landsat 7", "Landsat 8", "Landsat 9"],
    },
  ]) {
    const calls: Array<Record<string, unknown>> = [];
    const view = render(
      <ManualConditionsPanel
        {...panelProps({
          availableSources: [fixture.source],
          activeResourceId: fixture.source.resource_id,
          opticalDraft: {},
          onOpticalDraftChange: (draft) => calls.push(draft),
        })}
      />,
    );
    const group = view.getByTestId("optical-platform-filter");
    assert.deepEqual(pressed(group), fixture.labels);
    fireEvent.click(within(group).getByRole("button", { name: fixture.labels[0] }));
    assert.deepEqual(calls.at(-1)?.platform, fixture.labels.length === 3
      ? ["sentinel_2b", "sentinel_2c"]
      : ["landsat_5", "landsat_7", "landsat_8", "landsat_9"]);
    assert.ok(within(group).getByTestId("satellite-platform-info-trigger"));
    view.unmount();
  }
});

test("resolveEffectiveDemSourceDatum matches filename basename only and covers ASTER/GEM-15/FABDEM/NISAR", () => {
  // Parent folder containing 'WGS84' must NEVER classify orthometric SRTM as WGS84_ELLIPSOID
  assert.deepEqual(
    resolveEffectiveDemSourceDatum("D:\\WGS84_Project\\srtm_30m.tif", "auto"),
    { datum: "EGM96", inferredByFallback: false },
  );
  assert.deepEqual(
    resolveEffectiveDemSourceDatum("/data/wgs84_utm/cop30_tile.tif", "auto"),
    { datum: "EGM2008", inferredByFallback: false },
  );
  // Bare horizontal CRS 'wgs84' in filename must NOT be mistaken for vertical WGS84_ELLIPSOID
  assert.deepEqual(
    resolveEffectiveDemSourceDatum("/tmp/dem_wgs84.tif", "auto"),
    { datum: "EGM2008", inferredByFallback: true },
  );
  // Explicit ellipsoidal markers & NISAR_DEM resolve to WGS84_ELLIPSOID
  assert.deepEqual(
    resolveEffectiveDemSourceDatum("/tmp/srtm_wgs84_ellipsoid.tif", "auto"),
    { datum: "WGS84_ELLIPSOID", inferredByFallback: false },
  );
  assert.deepEqual(
    resolveEffectiveDemSourceDatum("/tmp/nisar_dem_tile.tif", "auto"),
    { datum: "WGS84_ELLIPSOID", inferredByFallback: false },
  );
  // ASTER / ASTGTM / GEM-15 -> EGM96; FABDEM -> EGM2008
  assert.deepEqual(
    resolveEffectiveDemSourceDatum("/tmp/ASTGTM_N30E103.tif", "auto"),
    { datum: "EGM96", inferredByFallback: false },
  );
  assert.deepEqual(
    resolveEffectiveDemSourceDatum("/tmp/aster_gdem_v3.tif", "auto"),
    { datum: "EGM96", inferredByFallback: false },
  );
  assert.deepEqual(
    resolveEffectiveDemSourceDatum("/tmp/gem-15_dtm.tif", "auto"),
    { datum: "EGM96", inferredByFallback: false },
  );
  assert.deepEqual(
    resolveEffectiveDemSourceDatum("/tmp/fabdem_v12.tif", "auto"),
    { datum: "EGM2008", inferredByFallback: false },
  );
});

test("native WGS84 ellipsoidal DEMs hide contradictory Geoid Model and ellipsoid conversion checkbox while keeping SARscape export", () => {
  for (const nativeSource of ["SRTM_GL1_ELLIPSOIDAL", "AW3D30_ELLIPSOIDAL", "NISAR_DEM"]) {
    const view = render(
      <ManualConditionsPanel
        {...panelProps({
          scientificMode: "dem",
          demSource: nativeSource,
          autoConvertEllipsoid: true,
        })}
      />,
    );
    assert.ok(view.queryByTestId("dem-geoid-not-needed-badge") !== null, `${nativeSource} must show no-geoid-conversion badge`);
    assert.ok(view.queryByTestId("dem-already-wgs84-ellipsoid-info") !== null, `${nativeSource} must show native WGS84 ellipsoid note`);
    assert.ok(view.queryByTestId("dem-toggle-wgs84-ellipsoid") === null, `${nativeSource} must NOT show convert-to-WGS84 checkbox`);
    assert.ok(view.queryByTestId("dem-toggle-export-sarscape") !== null, `${nativeSource} must keep SARscape export checkbox`);
    assert.equal((view.container.textContent || "").includes("水准面模型：WGS84"), false);
    view.unmount();
  }

  // Orthometric DEM (COP30) retains Geoid Model and ellipsoid conversion checkbox
  const copView = render(
    <ManualConditionsPanel
      {...panelProps({
        scientificMode: "dem",
        demSource: "COP30",
        autoConvertEllipsoid: true,
      })}
    />,
  );
  assert.ok(copView.queryByTestId("dem-toggle-wgs84-ellipsoid") !== null);
  assert.ok(copView.queryByTestId("dem-already-wgs84-ellipsoid-info") === null);
  assert.ok((copView.container.textContent || "").includes("EGM2008"));
  copView.unmount();
});
