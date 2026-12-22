import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { within } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import {
  ManualConditionsPanel,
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
