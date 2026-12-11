import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { Checkbox } from "./checkbox";
import { MiddleTruncateText, splitMiddleEllipsis } from "./MiddleTruncateText";
import { IntentionalMenuSurface } from "../desktop/IntentionalMenuSurface";
import { CompanionDownloadPopover } from "../desktop/CompanionDownloadPopover";
import { CatalogWorkbenchDock } from "../CatalogWorkbenchDock";
import { ManualConditionsPanel } from "../desktop/ManualConditionsPanel";
import type { SourceDescriptor } from "../../shell/api/types";
import type { Bbox } from "../../lib/bridge";

test("MiddleTruncateText preserves surrogate pairs, aria-label, and full textContent", () => {
  const emojiFilename = "🛰️🌍S1A_IW_SLC__1SDV_20240408T100132_053341_067676_8A12.SAFE";
  const [head, tail] = splitMiddleEllipsis(emojiFilename, 12);
  assert.equal(head + tail, emojiFilename);
  assert.ok(tail.endsWith("_8A12.SAFE"));
  // Ensure no broken UTF-16 surrogate halves at the split boundary
  assert.equal(Array.from(head).join(""), head);
  assert.equal(Array.from(tail).join(""), tail);

  const view = render(<MiddleTruncateText text={emojiFilename} />);
  const root = view.container.firstElementChild as HTMLElement;
  assert.equal(root.getAttribute("aria-label"), emojiFilename);
  assert.equal(root.getAttribute("title"), emojiFilename);
  assert.equal(root.textContent, emojiFilename);
  cleanup();
});

test("Checkbox direct click on rounded-square visual box toggles once even outside label", () => {
  let changes = 0;
  let lastChecked = false;
  let parentClicks = 0;

  function Harness() {
    const [checked, setChecked] = useState(false);
    return (
      <div onClick={() => { parentClicks += 1; }}>
        <span onClick={(e) => e.stopPropagation()}>
          <Checkbox
            checked={checked}
            aria-label="standalone-box"
            onChange={(e) => {
              changes += 1;
              lastChecked = e.target.checked;
              setChecked(e.target.checked);
            }}
          />
        </span>
      </div>
    );
  }

  const view = render(<Harness />);
  const visualBox = view.container.querySelector('[data-checkbox-shape="rounded-square"]') as HTMLElement;
  const input = view.getByLabelText("standalone-box") as HTMLInputElement;
  assert.ok(visualBox !== null);
  assert.equal(input.checked, false);

  // Clicking the input positioned over the visual box triggers onChange once without parent activation
  fireEvent.click(input);
  assert.equal(changes, 1);
  assert.equal(lastChecked, true);
  assert.equal(parentClicks, 0);
  cleanup();
});

test("CompanionDownloadPopover checkbox click toggles once without parent row double-toggle", () => {
  const calls: boolean[] = [];
  const view = render(
    <CompanionDownloadPopover
      isOpen={true}
      onClose={() => {}}
      activeResourceId="science.sentinel-1.standard.v1"
      selectedScenes={[
        {
          scene_id: "S1A_IW_SLC__1SDV_20240408T100132_053341_067676_8A12",
          date: "2024-04-08",
        } as any,
      ]}
      workingAoiBbox={{ west: 117.2, south: 31.8, east: 117.3, north: 31.9, crs: "EPSG:4326" }}
      companionState={{ preciseOrbit: false, dem: false, gacos: false }}
      onCompanionStateChange={(next) => calls.push(next.preciseOrbit)}
    />
  );

  const orbitInput = view.getByTestId("checkbox-precise-orbit") as HTMLInputElement;
  const orbitShape = orbitInput.parentElement?.querySelector('[data-checkbox-shape="rounded-square"]');
  assert.ok(orbitShape !== null);
  fireEvent.click(orbitInput);
  assert.deepEqual(calls, [true]);
  cleanup();
});

test("CatalogWorkbenchDock checkbox click fires onToggleProduct once without onActivateProduct", () => {
  let activated = 0;
  const toggled: Array<[string, boolean]> = [];

  const row = {
    provider_product_key: "S1A_TEST_KEY",
    display_name: "S1A_IW_SLC__1SDV_20240408T100132_053341_067676_8A12.SAFE",
    kind: "sar" as const,
    selected: false,
    acquisition_time: "2024-04-08",
    domain_field_cells: [],
    preview_url: null,
  };

  const view = render(
    <CatalogWorkbenchDock
      rows={[row as any]}
      products={[]}
      selectedProductKeys={new Set()}
      activeDownloadProductKeys={new Set()}
      pausedDownloadProductKeys={new Set()}
      taskProductKeys={new Set()}
      demTasks={[]}
      preview={{ status: "idle" } as any}
      activePreviewProductKey={null}
      previewProductLabel={null}
      filterQuery=""
      pageIndex={0}
      pageSize={20}
      preferences={{ collapsed: false, heightPx: 320 } as any}
      onPreferencesChange={() => {}}
      onFilterQueryChange={() => {}}
      onPageIndexChange={() => {}}
      onActivateProduct={() => { activated += 1; }}
      onToggleProduct={(key, sel) => toggled.push([key, sel])}
      onShowProductInfo={() => {}}
      onHideProductInfo={() => {}}
      onCopyProductInfo={() => {}}
      onPauseProduct={() => {}}
      onResumeProduct={() => {}}
      onDownloadSelected={() => {}}
      onClearSelection={() => {}}
    />
  );

  const checkboxInput = view.getByLabelText(`选择下载 ${row.display_name}`) as HTMLInputElement;
  const visualBox = checkboxInput.parentElement?.querySelector('[data-checkbox-shape="rounded-square"]');
  assert.ok(visualBox !== null);
  fireEvent.click(checkboxInput);
  assert.deepEqual(toggled, [["S1A_TEST_KEY", true]]);
  assert.equal(activated, 0);
  cleanup();
});

test("IntentionalMenuSurface handles rapid open-close-reopen and inline onPresentChange without unmount churn", () => {
  const events: boolean[] = [];

  function MenuHarness({ open }: { open: boolean }) {
    return (
      <IntentionalMenuSurface
        open={open}
        onPresentChange={(present) => events.push(present)}
      >
        <div role="menuitem">Item A</div>
      </IntentionalMenuSurface>
    );
  }

  const view = render(<MenuHarness open={true} />);
  assert.ok(view.queryByRole("menuitem") !== null);
  view.rerender(<MenuHarness open={false} />);
  assert.equal(view.queryByRole("menuitem"), null);
  view.rerender(<MenuHarness open={true} />);
  assert.ok(view.queryByRole("menuitem") !== null);
  assert.deepEqual(events, [true, false, true]);
  cleanup();
});

test("ManualConditionsPanel validates relativeOrbit/path/frame on blur, clears on valid/empty edit, resets on source switch, and reveals on submit", () => {
  const bbox: Bbox = { west: 117.2, south: 31.8, east: 117.3, north: 31.9, crs: "EPSG:4326" };
  const sources: SourceDescriptor[] = [
    {
      resource_id: "science.sentinel-1.standard.v1",
      group_id: "sentinel1",
      display_name_zh: "Sentinel-1",
      family: "sar",
      search_mode: "sar",
      filter_schema_id: null,
      filter_schema_revision: null,
      result_cap: 1000,
      accounts: ["asf.earthdata"],
      network_default: "direct",
      availability: "available",
      availability_reason_zh: null,
    },
    {
      resource_id: "science.nisar.l.rslc.provisional.v1",
      group_id: "nisar",
      display_name_zh: "NISAR L 波段 SAR",
      family: "sar",
      search_mode: "sar",
      filter_schema_id: null,
      filter_schema_revision: null,
      result_cap: 1000,
      accounts: ["asf.earthdata"],
      network_default: "direct",
      availability: "available",
      availability_reason_zh: null,
    },
  ];

  function PanelHarness() {
    const [resourceId, setResourceId] = useState(sources[0].resource_id);
    const [relativeOrbit, setRelativeOrbit] = useState<string | null>("");
    return (
      <div>
        <button type="button" data-testid="switch-src" onClick={() => setResourceId(sources[1].resource_id)}>
          switch
        </button>
        <ManualConditionsPanel
          scientificMode="sar"
          onScientificModeChange={() => {}}
          onResetParams={() => {}}
          availableSources={sources}
          activeResourceId={resourceId}
          onSelectSource={setResourceId}
          productType="SLC"
          onProductTypeChange={() => {}}
          workingAoi={bbox}
          workingGeometry={{ type: "Polygon", coordinates: [[[117.2, 31.8], [117.3, 31.8], [117.3, 31.9], [117.2, 31.9], [117.2, 31.8]]] }}
          aoiLabel="Test AOI"
          onReplaceAoi={async () => {}}
          onPreviewAdminGeometry={() => {}}
          onImportVectorSuccess={() => {}}
          startDate="2025-04-01"
          endDate="2025-06-30"
          onStartDateChange={() => {}}
          onEndDateChange={() => {}}
          orbitDirection="all"
          onOrbitDirectionChange={() => {}}
          relativeOrbit={relativeOrbit}
          onRelativeOrbitChange={setRelativeOrbit}
          frame={null}
          onFrameChange={() => {}}
          path={null}
          onPathChange={() => {}}
          beamModes={[]}
          onBeamModesChange={() => {}}
          pols={[]}
          onPolsChange={() => {}}
          searching={false}
          conditionsChanged={false}
          onTriggerSearch={() => {}}
          onCancelSearch={() => {}}
        />
      </div>
    );
  }

  const view = render(<PanelHarness />);
  // Expand orbit group if collapsed
  const orbitBtn = view.container.querySelector('[aria-controls="group-orbit-body"]') as HTMLElement | null;
  if (orbitBtn && orbitBtn.getAttribute("aria-expanded") === "false") {
    fireEvent.click(orbitBtn);
  }

  const getOrbitInput = () =>
    view.container.querySelector('input[aria-invalid]') as HTMLInputElement;

  // 1. Mid-typing invalid value ("abc") does NOT show red error before blur
  fireEvent.change(getOrbitInput(), { target: { value: "abc" } });
  assert.equal(getOrbitInput().getAttribute("aria-invalid"), "false");

  // 2. Blur on non-empty invalid value reveals error
  fireEvent.blur(getOrbitInput(), { target: { value: "abc" } });
  assert.equal(getOrbitInput().getAttribute("aria-invalid"), "true");

  // 3. Typing valid value clears blurred error; subsequent invalid edit defers until blur again
  fireEvent.change(getOrbitInput(), { target: { value: "42" } });
  assert.equal(getOrbitInput().getAttribute("aria-invalid"), "false");
  fireEvent.change(getOrbitInput(), { target: { value: "bad" } });
  assert.equal(getOrbitInput().getAttribute("aria-invalid"), "false");

  // 4. Clicking search button wrapper reveals errors even while disabled
  const searchBtn = view.getByTestId("btn-start-search");
  fireEvent.pointerDown(searchBtn);
  assert.equal(getOrbitInput().getAttribute("aria-invalid"), "true");

  // 5. Switching activeResourceId resets blurredFields
  fireEvent.click(view.getByTestId("switch-src"));
  assert.equal(getOrbitInput().getAttribute("aria-invalid"), "false");
  cleanup();
});
