import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import React from "react";
import { waitFor, within } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { ManualConditionsPanel, type ManualConditionsPanelProps } from "./ManualConditionsPanel";
import { VectorFeaturePickerModal } from "./VectorFeaturePickerModal";
import { emitLocalDesktopHostEvent } from "../../lib/desktopHostEvents";
import type { AoiPreviewOk } from "../../lib/bridge";
import { importVectorPreview } from "../../lib/vectorDropImport";

class TestFileReader {
  result: string | ArrayBuffer | null = null;
  error: DOMException | null = null;
  onload: (() => void) | null = null;
  onerror: (() => void) | null = null;
  readAsDataURL(file: File) {
    void file.text().then((text) => {
      this.result = `data:application/octet-stream;base64,${Buffer.from(text).toString("base64")}`;
      this.onload?.();
    });
  }
}
Object.defineProperty(globalThis, "FileReader", { configurable: true, value: TestFileReader });
afterEach(cleanup);

const geometry = { type: "Polygon", coordinates: [[[110,30],[111,30],[111,31],[110,31],[110,30]]] };
const bbox = { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" };

function preview(count = 1): AoiPreviewOk {
  return {
    ok: true, path: "aoi.geojson", file_name: "aoi.geojson", source_kind: "content",
    geojson: { type: "FeatureCollection", features: Array.from({ length: count }, (_, index) => ({
      type: "Feature", id: `f${index}`, properties: { name: `Area ${index}` }, geometry,
    })) },
    total_features: count, fields: ["name"], display_field: "name",
    features: Array.from({ length: count }, (_, index) => ({ id: `f${index}`, index: index + 1, name: `Area ${index}`, properties: { name: `Area ${index}` }, bbox })),
  };
}

function installApi(handler: (method: string, args: unknown[]) => unknown) {
  const api = new Proxy({}, { get: (_target, method: string) => (...args: unknown[]) => handler(String(method), args) });
  (window as unknown as { __insarDesktopCompatibility?: unknown }).__insarDesktopCompatibility = { api };
}

function panelProps(overrides: Partial<ManualConditionsPanelProps> = {}): ManualConditionsPanelProps {
  return {
    focusCondition: { group: "aoi", requestId: "vector-test" },
    scientificMode: "sar", onScientificModeChange: () => {}, onResetParams: () => {},
    availableSources: [], activeResourceId: "science.sentinel-1.standard.v1", onSelectSource: () => {},
    productType: "", onProductTypeChange: () => {}, workingAoi: bbox, workingGeometry: geometry,
    aoiLabel: "test", onReplaceAoi: async () => {}, onPreviewAdminGeometry: () => {}, onImportVectorSuccess: () => {},
    startDate: null, endDate: null, onStartDateChange: () => {}, onEndDateChange: () => {},
    orbitDirection: "ascending", onOrbitDirectionChange: () => {}, relativeOrbit: null, onRelativeOrbitChange: () => {},
    frame: null, onFrameChange: () => {}, searching: false, onTriggerSearch: () => {}, ...overrides,
  };
}

test("click import reads bytes, offers every format and multi-feature picker", async () => {
  const calls: Array<[string, unknown[]]> = [];
  installApi((method, args) => { calls.push([method, args]); return preview(2); });
  const view = render(<ManualConditionsPanel {...panelProps()} />);
  const input = view.container.querySelector('input[type="file"]') as HTMLInputElement;
  assert.match(input.accept, /\.kmz/);
  assert.match(input.accept, /\.zip/);
  assert.match(input.accept, /\.dbf/);
  assert.ok(input.multiple);
  await waitFor(() => assert.ok(view.getByRole("button", { name: "导入矢量" })));
  fireEvent.change(input, { target: { files: [new File(["{}"], "aoi.geojson", { type: "application/json" })] } });
  await waitFor(() => assert.ok(view.getByTestId("vector-feature-picker-modal")));
  assert.equal(calls[0][0], "preview_aoi_file_bytes");
  const dialog = view.getByTestId("vector-feature-picker-modal");
  assert.equal(within(dialog).getAllByTestId(/vector-feature-row-/).length, 2);
});

test("window native drop reaches the file importer when no map is mounted", async () => {
  const calls: Array<[string, unknown[]]> = [];
  installApi((method, args) => { calls.push([method, args]); return preview(1); });
  const successes: unknown[] = [];
  const view = render(<ManualConditionsPanel {...panelProps({ onImportVectorSuccess: (...args) => successes.push(args) })} />);
  await waitFor(() => assert.ok(view.getByRole("button", { name: "导入矢量" })));
  emitLocalDesktopHostEvent("workbench:file-drop", { kind: "drop", paths: ["/tmp/aoi.kml"] });
  await waitFor(() => assert.ok(calls.some(([method]) => method === "preview_aoi_file")));
  assert.equal(calls[0][0], "preview_aoi_file");
  assert.equal(calls[0][1][0], "/tmp/aoi.kml");
});

test("HTML5 drop sends shapefile sidecars as one bundle and opens feature picker", async () => {
  const calls: Array<[string, unknown[]]> = [];
  installApi((method, args) => { calls.push([method, args]); return preview(2); });
  const view = render(<ManualConditionsPanel {...panelProps()} />);
  const group = view.container.querySelector('[data-condition-group="aoi"]') as HTMLElement;
  fireEvent.drop(group, { dataTransfer: { files: [new File(["shp"], "aoi.shp"), new File(["prj"], "aoi.prj")] } });
  await waitFor(() => assert.ok(view.getByTestId("vector-feature-picker-modal")));
  assert.equal(calls[0][0], "preview_aoi_file_bundle");
  assert.deepEqual((calls[0][1][0] as Array<{ name: string }>).map((file) => file.name), ["aoi.shp", "aoi.prj"]);
});

test("click and drop surface parser details instead of an opaque generic error", async () => {
  installApi(() => ({ ok: false, error: "矢量文件预览失败", code: "AOI_GEOMETRY_INVALID", context: "KML Polygon ring 点数不足" }));
  const view = render(<ManualConditionsPanel {...panelProps()} />);
  const input = view.container.querySelector('input[type="file"]') as HTMLInputElement;
  fireEvent.change(input, { target: { files: [new File(["<kml/>"], "bad.kml")] } });
  await waitFor(() => assert.match(view.container.textContent || "", /KML Polygon ring 点数不足/));
  emitLocalDesktopHostEvent("workbench:file-drop", { kind: "drop", paths: ["/tmp/bad.kml"] });
  await waitFor(() => assert.match(view.container.textContent || "", /KML Polygon ring 点数不足/));
});

test("selected multi-feature import normalizes only the chosen feature without persistence", async () => {
  installApi(() => preview(2));
  const result = await importVectorPreview(preview(2), "aoi.geojson", { persistWorkingAoi: false, featureIds: ["f1"] });
  assert.equal(result.ok, true);
  if (!result.ok) return;
  assert.deepEqual((result.geometry as { features: Array<{ id: string }> }).features.map((feature) => feature.id), ["f1"]);
  assert.deepEqual(result.bbox, bbox);
});

test("feature picker filters, selects a subset and reports the chosen identities", async () => {
  let confirmed: { featureIds: string[] } | null = null;
  const view = render(<VectorFeaturePickerModal open preview={preview(3)} onCancel={() => {}} onConfirm={(value) => { confirmed = value; }} />);
  fireEvent.click(view.getByTestId("vector-feature-row-f1"));
  fireEvent.click(view.getByTestId("vector-feature-row-f2"));
  fireEvent.click(view.getByTestId("vector-picker-confirm"));
  assert.deepEqual(confirmed?.featureIds, ["f0"]);
});
