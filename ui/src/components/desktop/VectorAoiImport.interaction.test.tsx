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
import {
  advanceWorkingAoiMutationEpoch,
  captureWorkingAoiMutationEpoch,
  clearWorkingAoi,
  isCancelledWorkingAoiResult,
  previewAoiFileBytes,
  setWorkingAoi,
  setWorkingAoiGeojsonFeatures,
} from "../../lib/bridge";
import { importVectorPreview, vectorImportErrorMessage } from "../../lib/vectorDropImport";
import { MESSAGES } from "../../i18n/locales";
import { clearTestDesktopShellBridge, registerTestDesktopShellBridge } from "../../lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";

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
afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  Reflect.deleteProperty(window as unknown as Record<string, unknown>, "__insarDesktopCompatibility");
});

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

test("confirming two disjoint polygons sends both identities and persists the real MultiPolygon", async () => {
  const merged = {
    type: "MultiPolygon",
    coordinates: [
      [[[110,30],[110.5,30],[110.5,30.5],[110,30.5],[110,30]]],
      [[[111,30],[111.5,30],[111.5,30.5],[111,30.5],[111,30]]],
    ],
  };
  const normalizeCalls: any[] = [];
  const setCalls: any[] = [];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      aoiImport: async () => preview(2),
      aoiNormalize: async (request: any) => {
        normalizeCalls.push(request);
        return { ok: true, geojson: preview(2).geojson, geometry: merged, bbox: [110,30,111.5,30.5] };
      },
      setWorkingAoi: async (request: any) => {
        setCalls.push(request);
        return { state: "working", source_kind: request.source_kind, geometry: request.geometry, bbox: request.bbox, crs: request.crs, display_name: request.display_name };
      },
    },
  });
  const successes: unknown[][] = [];
  const view = render(<ManualConditionsPanel {...panelProps({ onImportVectorSuccess: (...args) => successes.push(args) })} />);
  fireEvent.change(view.container.querySelector('input[type="file"]') as HTMLInputElement, { target: { files: [new File(["{}"], "aoi.geojson")] } });
  await waitFor(() => assert.ok(view.getByTestId("vector-feature-picker-modal")));
  fireEvent.click(view.getByTestId("vector-picker-confirm"));
  await waitFor(() => assert.equal(successes.length, 1));
  assert.deepEqual(normalizeCalls[0].feature_ids, ["f0", "f1"]);
  assert.deepEqual(setCalls[0].geometry, merged);
  assert.deepEqual(successes[0][0], merged);
  assert.equal(view.queryByTestId("vector-feature-picker-modal"), null);
});

test("Manual import button uses the native Tauri multiple-file dialog and path importer", async () => {
  const one = preview(1);
  const geometry = (one.geojson as { features: Array<{ geometry: unknown }> }).features[0].geometry;
  const dialogCalls: unknown[][] = [];
  const importCalls: any[] = [];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    dialog: {
      ...base.dialog,
      pickOpenFiles: async (...args: unknown[]) => {
        dialogCalls.push(args);
        return { ok: true, path: "/tmp/aoi.geojson", paths: ["/tmp/aoi.geojson"] };
      },
    },
    application: {
      ...base.application,
      aoiImport: async (request: any) => { importCalls.push(request); return one; },
      aoiNormalize: async () => ({ ok: true, geometry, bbox: [110,30,111,31] }),
      setWorkingAoi: async (request: any) => ({ state: "working", source_kind: request.source_kind, geometry: request.geometry, bbox: request.bbox, crs: request.crs, display_name: request.display_name }),
    },
  });
  const successes: unknown[][] = [];
  const view = render(<ManualConditionsPanel {...panelProps({ onImportVectorSuccess: (...args) => successes.push(args) })} />);
  const originalClick = HTMLInputElement.prototype.click;
  let hiddenInputClicks = 0;
  HTMLInputElement.prototype.click = function () { hiddenInputClicks += 1; };
  try {
    fireEvent.click(view.getByRole("button", { name: "导入矢量" }));
    await waitFor(() => assert.equal(successes.length, 1));
    assert.equal(hiddenInputClicks, 0, "desktop click never depends on a hidden HTML input");
    assert.equal(dialogCalls.length, 1);
    assert.deepEqual(dialogCalls[0][1], ["矢量文件 (*.geojson;*.json;*.kml;*.kmz;*.shp;*.zip)"]);
    assert.equal(importCalls[0].source, "path");
    assert.equal(importCalls[0].path, "/tmp/aoi.geojson");
  } finally {
    HTMLInputElement.prototype.click = originalClick;
  }
});

test("failed picker confirmation and cancel allow an immediate second native dialog and import", async () => {
  let fail = true;
  const base = createWorkbenchTestDesktopShellBridge();
  let dialogCalls = 0;
  const merged = { type: "MultiPolygon", coordinates: [
    [[[110,30],[111,30],[111,31],[110,31],[110,30]]],
    [[[112,30],[113,30],[113,31],[112,31],[112,30]]],
  ] };
  registerTestDesktopShellBridge({
    ...base,
    dialog: {
      ...base.dialog,
      pickOpenFiles: async () => {
        dialogCalls += 1;
        return { ok: true, path: "/tmp/aoi.geojson", paths: ["/tmp/aoi.geojson"] };
      },
    },
    application: {
      ...base.application,
      aoiImport: async () => preview(2),
      aoiNormalize: async () => fail
        ? { ok: false, error: "AOI 要素归一化失败", context: "working AOI geometry must be a valid authoritative Polygon or MultiPolygon" }
        : { ok: true, geometry: merged, bbox: [110,30,113,31] },
      setWorkingAoi: async (request: any) => ({ state: "working", source_kind: request.source_kind, geometry: request.geometry, bbox: request.bbox, crs: request.crs, display_name: request.display_name }),
    },
  });
  const successes: unknown[][] = [];
  const view = render(<ManualConditionsPanel {...panelProps({ onImportVectorSuccess: (...args) => successes.push(args) })} />);
  fireEvent.change(view.container.querySelector('input[type="file"]') as HTMLInputElement, { target: { files: [new File(["{}"], "first.geojson")] } });
  await waitFor(() => assert.ok(view.getByTestId("vector-feature-picker-modal")));
  fireEvent.click(view.getByTestId("vector-picker-confirm"));
  await waitFor(() => assert.match(view.container.textContent || "", /working AOI geometry must be a valid authoritative Polygon or MultiPolygon/));
  fireEvent.click(within(view.getByTestId("vector-feature-picker-modal")).getByRole("button", { name: "取消" }));
  await waitFor(() => assert.equal(view.queryByTestId("vector-feature-picker-modal"), null));

  fail = false;
  fireEvent.click(view.getByRole("button", { name: "导入矢量" }));
  await waitFor(() => assert.equal(dialogCalls, 1, "click after failure/cancel immediately opens the native chooser again"));
  await waitFor(() => assert.ok(view.getByTestId("vector-feature-picker-modal")));
  fireEvent.click(view.getByTestId("vector-picker-confirm"));
  await waitFor(() => assert.equal(successes.length, 1));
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

test("AOI error banner shows readable AOI message with dismiss button and never sticks after Reset or revision bump", async () => {
  installApi(() => ({
    ok: false,
    error: "当前操作未能取得有效的后台响应，暂时无法确认结果。请先刷新配置或已有任务状态；已发出的请求不要重复提交。",
    code: "V3_APPLICATION_INVALID_REQUEST",
    context: "AOI_GEOMETRY_INVALID: KML Polygon ring 点数不足",
  }));
  let resetCalls = 0;
  const view = render(
    <ManualConditionsPanel
      {...panelProps({
        aoiErrorResetRevision: 0,
        onResetParams: () => { resetCalls += 1; },
      })}
    />,
  );
  const input = view.container.querySelector('input[type="file"]') as HTMLInputElement;
  fireEvent.change(input, { target: { files: [new File(["<kml/>"], "bad.kml")] } });
  await waitFor(() => assert.ok(view.queryByTestId("aoi-vector-error-banner") !== null));
  const banner = view.getByTestId("aoi-vector-error-banner");
  assert.match(banner.textContent || "", /KML Polygon ring 点数不足/);
  assert.doesNotMatch(banner.textContent || "", /未能取得有效的后台响应/);

  // Manual dismiss button clears banner.
  const dismissBtn = view.getByTestId("aoi-vector-error-dismiss");
  assert.equal(dismissBtn.getAttribute("aria-label"), "关闭范围错误提示");
  fireEvent.click(dismissBtn);
  await waitFor(() => assert.ok(view.queryByTestId("aoi-vector-error-banner") === null));

  // Trigger error again, then clear via Reset button.
  fireEvent.change(view.container.querySelector('input[type="file"]') as HTMLInputElement, {
    target: { files: [new File(["<kml/>"], "bad2.kml")] },
  });
  await waitFor(() => assert.ok(view.queryByTestId("aoi-vector-error-banner") !== null));
  fireEvent.click(view.getByRole("button", { name: "重置" }));
  assert.equal(resetCalls, 1);
  await waitFor(() => assert.ok(view.queryByTestId("aoi-vector-error-banner") === null));

  // Trigger error again, then clear via aoiErrorResetRevision bump (simulating map draw / clear / admin load).
  fireEvent.change(view.container.querySelector('input[type="file"]') as HTMLInputElement, {
    target: { files: [new File(["<kml/>"], "bad3.kml")] },
  });
  await waitFor(() => assert.ok(view.queryByTestId("aoi-vector-error-banner") !== null));
  view.rerender(
    <ManualConditionsPanel
      {...panelProps({
        aoiErrorResetRevision: 1,
        onResetParams: () => { resetCalls += 1; },
      })}
    />,
  );
  await waitFor(() => assert.ok(view.queryByTestId("aoi-vector-error-banner") === null));
});

test("clearing AOI and out-of-order stale failed vector import do not resurrect error banner", async () => {
  let rejectStale!: (value: unknown) => void;
  const stalePromise = new Promise((resolve) => {
    rejectStale = resolve;
  });
  installApi(() => stalePromise);
  const view = render(<ManualConditionsPanel {...panelProps({ aoiErrorResetRevision: 0 })} />);
  const input = view.container.querySelector('input[type="file"]') as HTMLInputElement;
  fireEvent.change(input, { target: { files: [new File(["<kml/>"], "slow_bad.kml")] } });

  // Simulate user clearing AOI via AdminRegionSearch clear button while the slow KML import is in flight.
  fireEvent.click(view.getByTestId("aoi-search-clear"));

  // Now the older KML import resolves with a failure — must NOT resurrect the banner.
  rejectStale({
    ok: false,
    code: "AOI_GEOMETRY_INVALID",
    error: "矢量文件预览失败",
    context: "KML Polygon ring 点数不足",
  });
  await new Promise((resolve) => setTimeout(resolve, 25));
  assert.ok(view.queryByTestId("aoi-vector-error-banner") === null);

  // Also verify bumping aoiErrorResetRevision invalidates an in-flight failed promise.
  let rejectStale2: ((value: unknown) => void) | null = null;
  installApi(() => new Promise((resolve) => { rejectStale2 = resolve; }));
  fireEvent.change(view.container.querySelector('input[type="file"]') as HTMLInputElement, {
    target: { files: [new File(["<kml/>"], "slow_bad2.kml")] },
  });
  await waitFor(() => assert.equal(typeof rejectStale2, "function"));
  view.rerender(<ManualConditionsPanel {...panelProps({ aoiErrorResetRevision: 1 })} />);
  rejectStale2!({
    ok: false,
    code: "AOI_GEOMETRY_INVALID",
    error: "矢量文件预览失败",
    context: "KML Polygon ring 点数不足",
  });
  await new Promise((resolve) => setTimeout(resolve, 25));
  assert.ok(view.queryByTestId("aoi-vector-error-banner") === null);
});

test("bridge AOI preview, normalize, and vectorImportErrorMessage preserve genuine unavailable and avoid duplicating AOI context", async () => {
  const uncertainZh = MESSAGES["zh-CN"].errors.messageKeys.application_service.unavailable;
  // Genuine standalone unavailable string and V3_APPLICATION_UNAVAILABLE stay intact.
  assert.equal(
    vectorImportErrorMessage(uncertainZh, MESSAGES["zh-CN"].errors.bridgeText.aoiImportFailedFallback),
    uncertainZh,
  );
  assert.equal(
    vectorImportErrorMessage(
      { ok: false, code: "V3_APPLICATION_UNAVAILABLE", error: uncertainZh },
      MESSAGES["zh-CN"].errors.bridgeText.aoiImportFailedFallback,
    ),
    uncertainZh,
  );
  // Structured AOI validation error emits one clean message without duplicating raw context.
  const single = vectorImportErrorMessage(
    { ok: false, code: "V3_APPLICATION_INVALID_REQUEST", error: uncertainZh, context: "AOI_GEOMETRY_INVALID: KML Polygon ring 点数不足" },
    "fallback",
  );
  assert.equal(single, "KML Polygon ring 点数不足");
  assert.equal(
    vectorImportErrorMessage(
      { ok: false, error: "矢量文件预览失败", context: "token=secret-value" },
      MESSAGES["zh-CN"].errors.bridgeText.aoiImportFailedFallback,
    ),
    MESSAGES["zh-CN"].errors.bridgeText.aoiImportFailedFallback,
  );

  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { invoke: async () => null };
  try {
    const base = createWorkbenchTestDesktopShellBridge();
    registerTestDesktopShellBridge({
      ...base,
      application: {
        ...base.application,
        aoiImport: async () => ({
          ok: false,
          code: "V3_APPLICATION_INVALID_REQUEST",
          error: "矢量文件预览失败",
          context: "AOI_GEOMETRY_INVALID: KML Polygon ring 点数不足",
        }),
        aoiNormalize: async () => ({
          ok: false,
          code: "V3_APPLICATION_UNAVAILABLE",
          error: uncertainZh,
        }),
      },
    });
    const previewRes = await previewAoiFileBytes("bad.kml", "AAAA");
    assert.equal(previewRes.ok, false);
    if (!previewRes.ok) {
      assert.equal(previewRes.error, "KML Polygon ring 点数不足");
      assert.equal(previewRes.error.split("KML Polygon ring 点数不足").length - 1, 1);
      assert.doesNotMatch(previewRes.error, /未能取得有效的后台响应|ApplicationService/);
    }
    const unavailableRes = await setWorkingAoiGeojsonFeatures({ type: "FeatureCollection", features: [] }, []);
    assert.equal(unavailableRes.ok, false);
    if (!unavailableRes.ok) {
      assert.equal(unavailableRes.code, "V3_APPLICATION_UNAVAILABLE");
      assert.equal(unavailableRes.error, uncertainZh);
    }
  } finally {
    Reflect.deleteProperty(window as unknown as Record<string, unknown>, "__TAURI_INTERNALS__");
  }
});

test("overlapping admin save finishing during a newer vector import never leaves vectorBusy stuck", async () => {
  let finishAdminSave!: () => void;
  let resolveVectorPreview: ((value: unknown) => void) | null = null;
  installApi(() => new Promise((resolve) => { resolveVectorPreview = resolve; }));

  const view = render(
    <ManualConditionsPanel
      {...panelProps({
        onReplaceAoi: () => new Promise<void>((resolve) => { finishAdminSave = resolve; }),
      })}
    />,
  );
  // Start an admin clear/replace save (stays pending).
  fireEvent.click(view.getByTestId("aoi-search-clear"));
  await waitFor(() => assert.equal(typeof finishAdminSave, "function"));

  // While admin save is still in flight, start a newer vector import.
  const input = view.container.querySelector('input[type="file"]') as HTMLInputElement;
  fireEvent.change(input, { target: { files: [new File(["<kml/>"], "newer.kml")] } });
  await waitFor(() => assert.equal(typeof resolveVectorPreview, "function"));
  const importBtn = view.getByRole("button", { name: "导入矢量" }) as HTMLButtonElement;
  assert.equal(importBtn.disabled, true);

  // Earlier admin save resolves now — must NOT cancel or freeze vectorBusy on the newer import!
  finishAdminSave();
  await new Promise((resolve) => setTimeout(resolve, 15));

  // Complete the newer vector import with a failure — vectorBusy MUST release cleanly and show its error.
  resolveVectorPreview!({
    ok: false,
    code: "AOI_GEOMETRY_INVALID",
    error: "矢量文件预览失败",
    context: "AOI_GEOMETRY_INVALID: KML Polygon ring 点数不足",
  });
  await waitFor(() => assert.equal(importBtn.disabled, false));
  await waitFor(() => assert.ok(view.queryByTestId("aoi-vector-error-banner") !== null));
  assert.match(view.getByTestId("aoi-vector-error-banner").textContent || "", /KML Polygon ring 点数不足/);
});

test("panel vector import cancelled while aoi_normalize is pending never calls setWorkingAoi", async () => {
  const one = preview(1);
  let resolveNormalize!: (value: unknown) => void;
  const setCalls: unknown[] = [];
  const successes: unknown[] = [];
  const base = createWorkbenchTestDesktopShellBridge();
  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { invoke: async () => null };
  try {
    registerTestDesktopShellBridge({
      ...base,
      application: {
        ...base.application,
        aoiImport: async () => one,
        aoiNormalize: () => new Promise((resolve) => { resolveNormalize = resolve; }),
        setWorkingAoi: async (request: any) => {
          setCalls.push(request);
          return {
            state: "working",
            source_kind: request.source_kind,
            geometry: request.geometry,
            bbox: request.bbox,
            crs: request.crs,
            display_name: request.display_name,
          };
        },
      },
    });
    const view = render(
      <ManualConditionsPanel
        {...panelProps({
          onImportVectorSuccess: (...args) => successes.push(args),
        })}
      />,
    );
    const input = view.container.querySelector('input[type="file"]') as HTMLInputElement;
    fireEvent.change(input, { target: { files: [new File(["{}"], "stale.geojson")] } });
    await waitFor(() => assert.equal(typeof resolveNormalize, "function"));

    // User clears AOI while normalization is still in flight.
    fireEvent.click(view.getByTestId("aoi-search-clear"));

    // Now normalization resolves; stale import must NOT persist or update UI.
    resolveNormalize({ ok: true, geometry, bbox: [110, 30, 111, 31] });
    await new Promise((resolve) => setTimeout(resolve, 25));

    assert.equal(setCalls.length, 0);
    assert.equal(successes.length, 0);
    assert.equal((view.getByRole("button", { name: "导入矢量" }) as HTMLButtonElement).disabled, false);
    assert.equal(view.queryByTestId("aoi-vector-error-banner"), null);
  } finally {
    Reflect.deleteProperty(window as unknown as Record<string, unknown>, "__TAURI_INTERNALS__");
  }
});

test("native drop vector import cancelled synchronously via mutation epoch while aoi_normalize is pending never calls setWorkingAoi", async () => {
  const one = preview(1);
  let resolveNormalize!: (value: unknown) => void;
  const setCalls: unknown[] = [];
  const successes: unknown[] = [];
  const base = createWorkbenchTestDesktopShellBridge();
  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { invoke: async () => null };
  try {
    registerTestDesktopShellBridge({
      ...base,
      application: {
        ...base.application,
        aoiImport: async () => one,
        aoiNormalize: () => new Promise((resolve) => { resolveNormalize = resolve; }),
        setWorkingAoi: async (request: any) => {
          setCalls.push(request);
          return {
            state: "working",
            source_kind: request.source_kind,
            geometry: request.geometry,
            bbox: request.bbox,
            crs: request.crs,
            display_name: request.display_name,
          };
        },
      },
    });
    const view = render(
      <ManualConditionsPanel
        {...panelProps({
          onImportVectorSuccess: (...args) => successes.push(args),
        })}
      />,
    );
    emitLocalDesktopHostEvent("workbench:file-drop", { kind: "drop", paths: ["/tmp/stale_drop.kml"] });
    await waitFor(() => assert.equal(typeof resolveNormalize, "function"));

    // Simulate synchronous DesktopWorkbench clear/draw/region mutation before React re-renders.
    advanceWorkingAoiMutationEpoch();
    resolveNormalize({ ok: true, geometry, bbox: [110, 30, 111, 31] });
    await new Promise((resolve) => setTimeout(resolve, 25));

    assert.equal(setCalls.length, 0);
    assert.equal(successes.length, 0);
    assert.equal((view.getByRole("button", { name: "导入矢量" }) as HTMLButtonElement).disabled, false);
    assert.equal(view.queryByTestId("aoi-vector-error-banner"), null);
  } finally {
    Reflect.deleteProperty(window as unknown as Record<string, unknown>, "__TAURI_INTERNALS__");
  }
});

test("working AOI mutations serialize in FIFO order and skip superseded queued saves", async () => {
  const events: string[] = [];
  let releaseFirstSave!: () => void;
  const firstSaveGate = new Promise<void>((resolve) => { releaseFirstSave = resolve; });
  const base = createWorkbenchTestDesktopShellBridge();
  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { invoke: async () => null };
  try {
    registerTestDesktopShellBridge({
      ...base,
      application: {
        ...base.application,
        setWorkingAoi: async (request: any) => {
          events.push(`set:start:${request.display_name}`);
          if (request.display_name === "older") {
            await firstSaveGate;
          }
          events.push(`set:end:${request.display_name}`);
          return {
            state: "working",
            source_kind: request.source_kind,
            geometry: request.geometry,
            bbox: request.bbox,
            crs: request.crs,
            display_name: request.display_name,
          };
        },
        clearWorkingAoi: async () => {
          events.push("clear");
          return { ok: true };
        },
      },
    });

    const olderEpoch = advanceWorkingAoiMutationEpoch();
    const olderPromise = setWorkingAoi(geometry, "older", "uploaded_geometry", {
      shouldCommit: () => olderEpoch === captureWorkingAoiMutationEpoch(),
    });
    await waitFor(() => assert.deepEqual(events, ["set:start:older"]));

    // Queued save that will be superseded before it reaches the head of the queue.
    const middleEpoch = advanceWorkingAoiMutationEpoch();
    const middlePromise = setWorkingAoi(geometry, "middle-superseded", "uploaded_geometry", {
      shouldCommit: () => middleEpoch === captureWorkingAoiMutationEpoch(),
    });

    // Newer clear supersedes middle save and must execute strictly after older finishes.
    const clearEpoch = advanceWorkingAoiMutationEpoch();
    const clearPromise = clearWorkingAoi({
      shouldCommit: () => clearEpoch === captureWorkingAoiMutationEpoch(),
    });

    // Release older in-flight save; middle must be skipped, clear must execute last.
    releaseFirstSave();
    const [, middleRes, clearRes] = await Promise.all([olderPromise, middlePromise, clearPromise]);
    assert.equal(isCancelledWorkingAoiResult(middleRes), true);
    assert.equal(clearRes.ok, true);
    assert.deepEqual(events, ["set:start:older", "set:end:older", "clear"]);
  } finally {
    Reflect.deleteProperty(window as unknown as Record<string, unknown>, "__TAURI_INTERNALS__");
  }
});

test("importVectorPreview with persistWorkingAoi aborts before setWorkingAoi when shouldCommit flips false", async () => {
  let resolveNormalize!: (value: unknown) => void;
  let commitAllowed = true;
  const setCalls: unknown[] = [];
  const base = createWorkbenchTestDesktopShellBridge();
  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { invoke: async () => null };
  try {
    registerTestDesktopShellBridge({
      ...base,
      application: {
        ...base.application,
        aoiNormalize: () => new Promise((resolve) => { resolveNormalize = resolve; }),
        setWorkingAoi: async (request: any) => {
          setCalls.push(request);
          return {
            state: "working",
            source_kind: request.source_kind,
            geometry: request.geometry,
            bbox: request.bbox,
            crs: request.crs,
            display_name: request.display_name,
          };
        },
      },
    });
    const pending = importVectorPreview(preview(1), "drop.kml", {
      persistWorkingAoi: true,
      shouldCommit: () => commitAllowed,
    });
    await waitFor(() => assert.equal(typeof resolveNormalize, "function"));
    commitAllowed = false;
    resolveNormalize({ ok: true, geometry, bbox: [110, 30, 111, 31] });
    const res = await pending;
    assert.equal(isCancelledWorkingAoiResult(res), true);
    assert.equal(setCalls.length, 0);
  } finally {
    Reflect.deleteProperty(window as unknown as Record<string, unknown>, "__TAURI_INTERNALS__");
  }
});
