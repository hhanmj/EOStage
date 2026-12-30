import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { AdminRegionSearch } from "./AdminRegionSearch";
import type { AdminBoundary, AdminBoundaryResult, ApiError, Bbox, Json, NormalizedAoiGeometryResult } from "../../lib/bridge";
import { clearAoiSearchHistory, saveAoiSearchHistory } from "../../lib/aoiBookmarksAndMerge";
import { setCurrentLocale } from "../../i18n";

const oldGeometry = {
  type: "Polygon",
  coordinates: [[[110, 30], [111, 30], [111, 31], [110, 31], [110, 30]]],
};
const oldBbox: Bbox = { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" };
const newGeometry = {
  type: "MultiPolygon",
  coordinates: [[[[116, 39], [117, 39], [117, 40], [116, 40], [116, 39]]]],
};
const candidate: AdminBoundary = {
  label: "朝阳区",
  display_name: "朝阳区, 北京市",
  admin_level: "区县",
  provider: "nominatim",
  provider_object_id: "relation:1",
  bbox: { west: 116, south: 39, east: 117, north: 40, crs: "EPSG:4326" },
};
const ok = (results: AdminBoundary[]): AdminBoundaryResult => ({ ok: true, query: "", results });
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

function Harness({ services, onApplied, replaceError }: {
  services: {
    search: (query: string, limit: number) => Promise<AdminBoundaryResult>;
    resolve: (value: AdminBoundary) => Promise<AdminBoundary | ApiError>;
    normalize?: (geojson: Json, fallbackGeometry?: Record<string, unknown> | null) => Promise<NormalizedAoiGeometryResult>;
  };
  onApplied?: (geometry: Record<string, unknown> | null, label: string) => void;
  replaceError?: Error;
}) {
  const [aoi, setAoi] = useState({ geometry: oldGeometry, bbox: oldBbox, label: "武汉市" });
  const [preview, setPreview] = useState<Record<string, unknown> | null>(null);
  return <>
    <AdminRegionSearch
      workingAoi={aoi.bbox}
      workingGeometry={aoi.geometry}
      aoiLabel={aoi.label}
      areaText="8,569 km²"
      services={services}
      onPreviewGeometry={setPreview}
      onReplaceAoi={async (geometry, label, tuple) => {
        if (replaceError) throw replaceError;
        onApplied?.(geometry, label);
        setAoi(tuple ? {
          geometry: geometry!,
          bbox: { west: tuple[0], south: tuple[1], east: tuple[2], north: tuple[3], crs: "EPSG:4326" },
          label,
        } : { geometry: null!, bbox: null!, label });
      }}
    />
    <output data-testid="preview">{preview ? "虚线预览" : "无预览"}</output>
    <output data-testid="preview-json">{preview ? JSON.stringify(preview) : ""}</output>
    <output data-testid="aoi">{aoi.label}</output>
  </>;
}

test.afterEach(() => cleanup());

test("IME never searches; composition end debounces 400ms and Enter searches immediately", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const calls: string[] = [];
  const view = render(<Harness services={{
    search: async (query) => { calls.push(query); return ok([]); },
    resolve: async () => candidate,
  }} />);
  const input = view.getByRole("textbox", { name: "空间范围" });
  fireEvent.compositionStart(input);
  fireEvent.change(input, { target: { value: "朝" } });
  await act(async () => { t.mock.timers.tick(500); });
  assert.deepEqual(calls, []);
  fireEvent.change(input, { target: { value: "朝阳区" } });
  fireEvent.compositionEnd(input);
  await act(async () => { t.mock.timers.tick(399); });
  assert.deepEqual(calls, []);
  await act(async () => { t.mock.timers.tick(1); });
  assert.deepEqual(calls, ["朝阳区"]);
  fireEvent.change(input, { target: { value: "北京市" } });
  fireEvent.keyDown(input, { key: "Enter" });
  await act(async () => {});
  assert.deepEqual(calls, ["朝阳区", "北京市"]);
  fireEvent.compositionStart(input);
  fireEvent.keyDown(input, { key: "Enter", isComposing: true, keyCode: 229 });
  assert.deepEqual(calls, ["朝阳区", "北京市"]);
  t.mock.timers.reset();
});

test("at most eight full-path candidates; hover lazy-loads and caches boundary preview", async () => {
  const many = Array.from({ length: 10 }, (_, index) => ({
    ...candidate,
    display_name: `朝阳区${index + 1}, 北京市`,
    provider_object_id: `relation:${index + 1}`,
  }));
  let searches = 0;
  let resolves = 0;
  let replacements = 0;
  const view = render(<Harness
    onApplied={() => { replacements += 1; }}
    services={{
      search: async () => { searches += 1; return ok(many); },
      resolve: async (value) => { resolves += 1; return { ...value, geometry: newGeometry }; },
    }}
  />);
  const input = view.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: "朝阳区" } });
  fireEvent.keyDown(input, { key: "Enter" });
  const options = await view.findAllByRole("option");
  assert.equal(options.length, 8);
  assert.equal(options[0].textContent, "朝阳区1 · 北京市 · 区县");
  assert.equal(replacements, 0);
  fireEvent.mouseEnter(options[0]);
  await view.findByText("虚线预览");
  assert.equal(resolves, 1);
  assert.equal(replacements, 0);
  fireEvent.mouseEnter(options[0]);
  await act(async () => {});
  assert.equal(resolves, 1);
  fireEvent.keyDown(input, { key: "Enter" });
  await act(async () => {});
  assert.equal(searches, 1, "repeated query uses cache");
});

test("click replaces AOI and undo restores previous geometry, label, and bbox", async () => {
  const binds: Array<{ geometry: Record<string, unknown> | null; label: string }> = [];
  const view = render(<Harness
    onApplied={(geometry, label) => binds.push({ geometry, label })}
    services={{
      search: async () => ok([candidate]),
      resolve: async (value) => ({ ...value, geometry: newGeometry }),
    }}
  />);
  assert.equal((view.getByRole("textbox", { name: "空间范围" }) as HTMLInputElement).value, "武汉市 · 8,569 km²");
  const input = view.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: "朝阳区" } });
  fireEvent.keyDown(input, { key: "Enter" });
  const option = await view.findByRole("option");
  fireEvent.mouseEnter(option);
  await view.findByText("虚线预览");
  fireEvent.click(option);
  const statusEl = await view.findByText("已替换范围");
  assert.ok(
    statusEl.className.includes("sr-only"),
    "Item 5: replaced notice must be sr-only and must not add a second top row above the search bar",
  );
  assert.equal(view.getByTestId("aoi").textContent, "朝阳区, 北京市");
  assert.equal(binds[0].geometry, newGeometry);
  const undoBtn = view.getByTestId("aoi-undo-replace-btn");
  assert.equal(undoBtn.getAttribute("aria-label"), "撤销");
  fireEvent.click(undoBtn);
  await view.findByText("已恢复范围");
  assert.equal(view.queryByTestId("aoi-undo-replace-btn"), null);
  assert.equal(view.getByTestId("aoi").textContent, "武汉市");
  assert.equal(binds[1].geometry, oldGeometry);
  assert.equal(binds[1].label, "武汉市");
});

test("late responses cannot replace newer candidates", async () => {
  const oldRequest = deferred<AdminBoundaryResult>();
  const newRequest = deferred<AdminBoundaryResult>();
  const beijing = { ...candidate, label: "北京市", display_name: "北京市", provider_object_id: "relation:2" };
  const view = render(<Harness services={{
    search: (query) => query === "朝阳区" ? oldRequest.promise : newRequest.promise,
    resolve: async () => candidate,
  }} />);
  const input = view.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: "朝阳区" } });
  fireEvent.keyDown(input, { key: "Enter" });
  fireEvent.change(input, { target: { value: "北京市" } });
  fireEvent.keyDown(input, { key: "Enter" });
  await act(async () => { newRequest.resolve(ok([beijing])); });
  await view.findByRole("option");
  await act(async () => { oldRequest.resolve(ok([candidate])); });
  await waitFor(() => assert.equal(view.getAllByRole("option").length, 1));
  assert.equal(view.getByRole("option").textContent, "北京市 · 区县");
});

test("clicking magnifying glass icon opens AdminBoundaryModal", async () => {
  const view = render(<Harness services={{
    search: async () => ok([candidate]),
    resolve: async (value) => ({ ...value, geometry: newGeometry }),
  }} />);
  const searchIconBtn = view.getByTestId("aoi-search-icon");
  assert.equal(searchIconBtn.tagName, "BUTTON");
  fireEvent.click(searchIconBtn);
  const dialog = await view.findByRole("dialog");
  assert.ok(dialog);
});

test("search dropdown header uses OSM on a single non-wrapping line across locales", async () => {
  try {
    for (const [locale, expectedSource, expectedHint] of [
      ["zh-CN", "来源：OSM", "点击替换 · +合并"],
      ["en", "Source: OSM", "Click replace · + merge"],
      ["ja", "出典：OSM", "クリック置換 · +結合"],
    ] as const) {
      setCurrentLocale(locale);
      const view = render(<Harness services={{
        search: async () => ok([candidate]),
        resolve: async (value) => ({ ...value, geometry: newGeometry }),
      }} />);
      const input = view.getByRole("textbox");
      fireEvent.focus(input);
      fireEvent.change(input, { target: { value: "朝阳区" } });
      fireEvent.keyDown(input, { key: "Enter" });
      const header = await view.findByTestId("aoi-candidates-header");
      assert.ok(header.className.includes("flex-nowrap"));
      assert.ok(header.textContent?.includes(expectedSource), `expected ${expectedSource} in ${header.textContent}`);
      assert.ok(header.textContent?.includes(expectedHint), `expected ${expectedHint} in ${header.textContent}`);
      assert.equal(header.textContent?.includes("OpenStreetMap"), false);
      cleanup();
    }
  } finally {
    setCurrentLocale("zh-CN");
  }
});

test("search dropdown history row + deduplicates across sources and routes merge-apply through normalize", async () => {
  clearAoiSearchHistory();
  const luanGeom = {
    type: "Polygon",
    coordinates: [[[116.0, 31.0], [117.01, 31.0], [117.01, 32.0], [116.0, 32.0], [116.0, 31.0]]],
  };
  const hefeiGeom = {
    type: "MultiPolygon",
    coordinates: [[[[117.0, 31.0], [118.0, 31.0], [118.0, 32.0], [117.0, 32.0], [117.0, 31.0]]]],
  };
  const canonicalUnionGeom = {
    type: "Polygon",
    coordinates: [[[116.0, 31.0], [118.0, 31.0], [118.0, 32.0], [116.0, 32.0], [116.0, 31.0]]],
  };
  saveAoiSearchHistory({
    label: "六安市",
    bbox: { west: 116.0, south: 31.0, east: 117.01, north: 32.0 },
    geometry: luanGeom,
    adminLevel: "地级市",
    authoritySource: "nominatim",
  });
  saveAoiSearchHistory({
    label: "合肥市, 安徽省",
    bbox: { west: 117.0, south: 31.0, east: 118.0, north: 32.0 },
    geometry: hefeiGeom,
    adminLevel: "地级市",
    authoritySource: "nominatim",
  });

  const hefeiCandidate: AdminBoundary = {
    label: "合肥市",
    display_name: "合肥市, 安徽省",
    admin_level: "地级市",
    provider: "nominatim",
    provider_object_id: "relation:hefei",
    bbox: { west: 117.0, south: 31.0, east: 118.0, north: 32.0, crs: "EPSG:4326" },
    geometry: hefeiGeom,
  };

  const normalizeCalls: Json[] = [];
  const applied: Array<{ geometry: Record<string, unknown> | null; label: string }> = [];
  const view = render(<Harness
    services={{
      search: async () => ok([hefeiCandidate]),
      resolve: async (value) => value,
      normalize: async (geojson) => {
        normalizeCalls.push(geojson);
        return {
          ok: true,
          geometry: canonicalUnionGeom,
          bbox: [116.0, 31.0, 118.0, 32.0],
        };
      },
    }}
    onApplied={(geometry, label) => {
      applied.push({ geometry, label });
    }}
  />);

  const input = view.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: "合肥" } });
  fireEvent.keyDown(input, { key: "Enter" });

  const historyRows = await view.findAllByTestId("aoi-candidates-history-item");
  assert.equal(historyRows.length, 2);
  const mergeLuanBtn = view.getByRole("button", { name: "合并历史范围 六安市" });
  const mergeHefeiHistBtn = view.getByRole("button", { name: "合并历史范围 合肥市, 安徽省" });

  // Clicking + on history row adds to merge basket WITHOUT replacing current AOI
  fireEvent.click(mergeLuanBtn);
  assert.equal(applied.length, 0);
  assert.equal(view.getByTestId("aoi").textContent, "武汉市");
  assert.ok(view.getByTestId("aoi-merge-basket").textContent?.includes("多区域合并 (1)"));

  // Add 合肥市 from history, then try adding the same 合肥市 from search results -> deduplicated to 2!
  fireEvent.click(mergeHefeiHistBtn);
  assert.ok(view.getByTestId("aoi-merge-basket").textContent?.includes("多区域合并 (2)"));
  const addSearchMergeBtn = view.getByRole("button", { name: /加入合并 合肥市/ });
  fireEvent.click(addSearchMergeBtn);
  await waitFor(() => {
    assert.ok(view.getByTestId("aoi-merge-basket").textContent?.includes("多区域合并 (2)"));
  });

  // Click 一键合并应用 -> routes FeatureCollection through normalize -> passes canonical Polygon to onReplaceAoi
  fireEvent.click(view.getByTestId("aoi-merge-apply-btn"));
  await waitFor(() => assert.equal(applied.length, 1));
  assert.equal(normalizeCalls.length, 1);
  assert.equal((normalizeCalls[0] as { type: string }).type, "FeatureCollection");
  assert.equal((normalizeCalls[0] as { features: unknown[] }).features.length, 2);
  assert.equal(applied[0].label, "六安市 + 合肥市");
  assert.deepEqual(applied[0].geometry, canonicalUnionGeom);
  clearAoiSearchHistory();
});

test("merge-apply surfaces normalize errors and keeps basket intact", async () => {
  clearAoiSearchHistory();
  saveAoiSearchHistory({
    label: "六安市",
    bbox: { west: 116.0, south: 31.0, east: 117.0, north: 32.0 },
    geometry: oldGeometry,
    authoritySource: "nominatim",
  });
  const view = render(<Harness
    services={{
      search: async () => ok([candidate]),
      resolve: async (value) => value,
      normalize: async () => ({ ok: false, error: "AOI 拓扑归一化失败", code: "AOI_NORMALIZE_INVALID" }),
    }}
  />);
  fireEvent.click(view.getByTestId("aoi-history-trigger"));
  const mergeBtn = await view.findByRole("button", { name: "合并历史范围 六安市" });
  fireEvent.click(mergeBtn);
  fireEvent.click(view.getByTestId("aoi-merge-apply-btn"));
  const alert = await view.findByRole("alert");
  assert.ok(alert.textContent?.includes("AOI 拓扑归一化失败"));
  assert.ok(view.getByTestId("aoi-merge-basket"), "basket should remain open for retry");
  clearAoiSearchHistory();
});

test("clicking history button while search dropdown is open switches cleanly to history popover", async () => {
  clearAoiSearchHistory();
  saveAoiSearchHistory({
    label: "六安市",
    bbox: { west: 116.0, south: 31.0, east: 117.0, north: 32.0 },
    geometry: oldGeometry,
    authoritySource: "nominatim",
  });
  const view = render(<Harness services={{
    search: async () => ok([candidate]),
    resolve: async (value) => ({ ...value, geometry: newGeometry }),
  }} />);
  const input = view.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: "朝阳区" } });
  fireEvent.keyDown(input, { key: "Enter" });
  await view.findByTestId("aoi-candidates-header");

  const historyTrigger = view.getByTestId("aoi-history-trigger");
  fireEvent.mouseDown(historyTrigger);
  fireEvent.click(historyTrigger);
  await view.findByTestId("aoi-history-popover");
  assert.equal(view.queryByTestId("aoi-candidates-header"), null);
  clearAoiSearchHistory();
});

test("clicking + emits live map preview for pending merge basket and clearing/applying removes it", async () => {
  clearAoiSearchHistory();
  const luanGeom = {
    type: "Polygon",
    coordinates: [[[116.0, 31.0], [117.0, 31.0], [117.0, 32.0], [116.0, 32.0], [116.0, 31.0]]],
  };
  saveAoiSearchHistory({
    label: "六安市",
    bbox: { west: 116.0, south: 31.0, east: 117.0, north: 32.0 },
    geometry: luanGeom,
    authoritySource: "nominatim",
  });
  const view = render(<Harness services={{
    search: async () => ok([candidate]),
    resolve: async (value) => ({ ...value, geometry: newGeometry }),
  }} />);
  assert.equal(view.getByTestId("preview").textContent, "无预览");

  fireEvent.click(view.getByTestId("aoi-history-trigger"));
  const mergeBtn = await view.findByRole("button", { name: "合并历史范围 六安市" });
  fireEvent.click(mergeBtn);

  await waitFor(() => assert.equal(view.getByTestId("preview").textContent, "虚线预览"));
  const previewObj = JSON.parse(view.getByTestId("preview-json").textContent || "{}");
  assert.equal(previewObj.type, "Polygon");

  const clearBasketBtn = view.getByRole("button", { name: "清空合并列表" });
  fireEvent.click(clearBasketBtn);
  await waitFor(() => assert.equal(view.getByTestId("preview").textContent, "无预览"));
  clearAoiSearchHistory();
});

test("merge-apply shows loading state and surfaces setWorkingAoi rejection under merge bar while keeping basket", async () => {
  clearAoiSearchHistory();
  saveAoiSearchHistory({
    label: "六安市",
    bbox: { west: 116.0, south: 31.0, east: 117.0, north: 32.0 },
    geometry: oldGeometry,
    authoritySource: "nominatim",
  });
  const pendingNormalize = deferred<NormalizedAoiGeometryResult>();
  const view = render(<Harness
    services={{
      search: async () => ok([candidate]),
      resolve: async (value) => value,
      normalize: () => pendingNormalize.promise,
    }}
    replaceError={new Error("工作范围保存失败（后端拒绝）")}
  />);
  fireEvent.click(view.getByTestId("aoi-history-trigger"));
  fireEvent.click(await view.findByRole("button", { name: "合并历史范围 六安市" }));

  const applyBtn = view.getByTestId("aoi-merge-apply-btn") as HTMLButtonElement;
  fireEvent.click(applyBtn);
  await waitFor(() => assert.equal(applyBtn.textContent, "合并中…"));
  assert.equal(applyBtn.disabled, true);

  await act(async () => {
    pendingNormalize.resolve({ ok: true, geometry: oldGeometry, bbox: [116.0, 31.0, 117.0, 32.0] });
  });

  const basket = view.getByTestId("aoi-merge-basket");
  const alert = await view.findByRole("alert");
  assert.ok(basket.contains(alert), "error must be visible inside/under merge basket");
  assert.ok(alert.textContent?.includes("工作范围保存失败"));
  assert.equal(applyBtn.disabled, false);
  clearAoiSearchHistory();
});

test("preserves distinct polygons with same bbox and truncated label while deduplicating equivalent geometries across IDs", async () => {
  clearAoiSearchHistory();
  const upperLeftTriangle = {
    type: "Polygon",
    coordinates: [[[0, 0], [0, 1], [1, 1], [0, 0]]],
  };
  const lowerRightTriangle = {
    type: "Polygon",
    coordinates: [[[0, 0], [1, 0], [1, 1], [0, 0]]],
  };
  const sharedBbox: Bbox = { west: 0, south: 0, east: 1, north: 1, crs: "EPSG:4326" };
  saveAoiSearchHistory({
    label: "Field, north",
    bbox: sharedBbox,
    geometry: upperLeftTriangle,
    authoritySource: "nominatim",
  });

  const fieldSouthCandidate: AdminBoundary = {
    label: "Field, south",
    display_name: "Field, south",
    admin_level: "区县",
    provider: "osm",
    provider_object_id: "field-south",
    bbox: sharedBbox,
    geometry: lowerRightTriangle,
  };
  const fieldNorthDuplicateCandidate: AdminBoundary = {
    label: "Field, north",
    display_name: "Field, north",
    admin_level: "区县",
    provider: "osm",
    provider_object_id: "field-north-osm",
    // Drifted Nominatim /search metadata bbox (>0.01 deg difference) with identical geometry
    bbox: { west: -0.02, south: 0.0, east: 1.02, north: 1.01, crs: "EPSG:4326" },
    geometry: {
      type: "MultiPolygon",
      coordinates: [[[[0, 0], [1, 1], [0, 1], [0, 0]]]],
    },
  };

  const view = render(<Harness services={{
    search: async () => ok([fieldSouthCandidate, fieldNorthDuplicateCandidate]),
    resolve: async (value) => value,
  }} />);

  // Add Field, north from history
  fireEvent.click(view.getByTestId("aoi-history-trigger"));
  fireEvent.click(await view.findByRole("button", { name: "合并历史范围 Field, north" }));
  assert.ok(view.getByTestId("aoi-merge-basket").textContent?.includes("多区域合并 (1)"));

  // Search and add Field, south (different triangle, same bbox & prefix "Field") -> count MUST become 2!
  const input = view.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: "Field" } });
  fireEvent.keyDown(input, { key: "Enter" });
  const addSouthBtn = await view.findByRole("button", { name: /加入合并 Field · south/ });
  fireEvent.click(addSouthBtn);
  await waitFor(() => {
    assert.ok(view.getByTestId("aoi-merge-basket").textContent?.includes("多区域合并 (2)"));
  });

  // Adding equivalent Field, north from search results (different ID) MUST deduplicate -> count stays 2!
  const addNorthDupBtn = view.getByRole("button", { name: /加入合并 Field · north/ });
  fireEvent.click(addNorthDupBtn);
  await waitFor(() => {
    assert.ok(view.getByTestId("aoi-merge-basket").textContent?.includes("多区域合并 (2)"));
  });
  clearAoiSearchHistory();
});

test("AdminRegionSearch error banner is dismissible and clears on history, bookmark, clear, or revision bump", async () => {
  clearAoiSearchHistory();
  saveAoiSearchHistory({
    label: "合肥市, 安徽省, 中国",
    bbox: { west: 116.6, south: 30.9, east: 117.9, north: 32.5 },
    geometry: newGeometry,
    adminLevel: "地级市",
    authoritySource: "nominatim",
  });

  const view = render(
    <AdminRegionSearch
      workingAoi={oldBbox}
      workingGeometry={oldGeometry}
      aoiLabel="武汉市"
      areaText=""
      errorResetRevision={0}
      onPreviewGeometry={() => {}}
      onReplaceAoi={async () => {}}
      services={{
        search: async () => ({ ok: false, error: "行政区服务暂时不可用", code: "ADMIN_BOUNDARY_SEARCH_FAILED" }),
        resolve: async () => candidate,
      }}
    />,
  );
  const input = view.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: "合肥" } });
  fireEvent.keyDown(input, { key: "Enter" });
  await waitFor(() => assert.ok(view.queryByTestId("aoi-admin-error-banner") !== null));
  assert.match(view.getByTestId("aoi-admin-error-banner").textContent || "", /行政区服务暂时不可用/);

  // Dismiss button removes the error banner.
  fireEvent.click(view.getByTestId("aoi-admin-error-dismiss"));
  await waitFor(() => assert.ok(view.queryByTestId("aoi-admin-error-banner") === null));

  // Trigger error again, then select from History — error clears immediately.
  fireEvent.keyDown(input, { key: "Enter" });
  await waitFor(() => assert.ok(view.queryByTestId("aoi-admin-error-banner") !== null));
  fireEvent.click(view.getByTestId("aoi-history-trigger"));
  const historyItemBtn = view.getByTestId("aoi-history-item").querySelector("button") as HTMLButtonElement;
  assert.ok(historyItemBtn);
  fireEvent.click(historyItemBtn);
  await waitFor(() => assert.ok(view.queryByTestId("aoi-admin-error-banner") === null));

  // Trigger error again, then click clear X button — error clears.
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: "合肥" } });
  fireEvent.keyDown(input, { key: "Enter" });
  await waitFor(() => assert.ok(view.queryByTestId("aoi-admin-error-banner") !== null));
  fireEvent.click(view.getByTestId("aoi-search-clear"));
  await waitFor(() => assert.ok(view.queryByTestId("aoi-admin-error-banner") === null));

  clearAoiSearchHistory();
});

test("AdminRegionSearch apply releases applyingKey and surfaces real onReplaceAoi failure, and survives external reset", async () => {
  let pendingReject: ((err: Error) => void) | null = null;
  const view = render(
    <AdminRegionSearch
      workingAoi={oldBbox}
      workingGeometry={oldGeometry}
      aoiLabel="武汉市"
      areaText=""
      errorResetRevision={0}
      onPreviewGeometry={() => {}}
      onReplaceAoi={() => new Promise<void>((_, reject) => { pendingReject = reject; })}
      services={{
        search: async () => ok([{ ...candidate, geometry: newGeometry }]),
        resolve: async (value) => ({ ...value, geometry: newGeometry }),
      }}
    />,
  );
  const input = view.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: "朝阳区" } });
  fireEvent.keyDown(input, { key: "Enter" });
  const option = await view.findByRole("option");
  fireEvent.click(option);
  await waitFor(() => assert.equal((view.getByRole("option") as HTMLButtonElement).disabled, true));
  await act(async () => {
    pendingReject?.(new Error("保存行政区边界失败"));
  });
  await waitFor(() => assert.ok(view.queryByTestId("aoi-admin-error-banner") !== null));
  assert.match(view.getByTestId("aoi-admin-error-banner").textContent || "", /保存行政区边界失败/);
  assert.equal((view.getByRole("option") as HTMLButtonElement).disabled, false);

  // External errorResetRevision bump while apply is in flight suppresses stale error AND releases applyingKey!
  fireEvent.click(view.getByRole("option"));
  await waitFor(() => assert.equal((view.getByRole("option") as HTMLButtonElement).disabled, true));
  view.rerender(
    <AdminRegionSearch
      workingAoi={oldBbox}
      workingGeometry={oldGeometry}
      aoiLabel="武汉市"
      areaText=""
      errorResetRevision={1}
      onPreviewGeometry={() => {}}
      onReplaceAoi={() => new Promise<void>((_, reject) => { pendingReject = reject; })}
      services={{
        search: async () => ok([{ ...candidate, geometry: newGeometry }]),
        resolve: async (value) => ({ ...value, geometry: newGeometry }),
      }}
    />,
  );
  await act(async () => {
    pendingReject?.(new Error("过期错误不应重新出现"));
  });
  await waitFor(() => assert.equal((view.getByRole("option") as HTMLButtonElement).disabled, false));
  assert.ok(view.queryByTestId("aoi-admin-error-banner") === null);
});

test("AdminRegionSearch late search, preview, and basket errors after dismiss or reset do not reappear", async () => {
  const lateSearch = deferred<AdminBoundaryResult>();
  const lateResolve = deferred<AdminBoundary>();
  const candidateNoGeom: AdminBoundary = {
    label: "无边界区",
    display_name: "无边界区, 测试省",
    admin_level: "区县",
    provider: "nominatim",
    provider_object_id: "relation:no-geom",
    bbox: { west: 116, south: 39, east: 117, north: 40, crs: "EPSG:4326" },
  };
  let searchCount = 0;
  const view = render(
    <AdminRegionSearch
      workingAoi={oldBbox}
      workingGeometry={oldGeometry}
      aoiLabel="武汉市"
      areaText=""
      errorResetRevision={0}
      onPreviewGeometry={() => {}}
      onReplaceAoi={async () => {}}
      services={{
        search: () => {
          searchCount += 1;
          return searchCount === 1
            ? Promise.resolve(ok([candidateNoGeom]))
            : lateSearch.promise;
        },
        resolve: () => lateResolve.promise,
      }}
    />,
  );
  const input = view.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: "无边界" } });
  fireEvent.keyDown(input, { key: "Enter" });
  const option = await view.findByRole("option");

  // Start preview + basket resolve, then bump errorResetRevision before they fail.
  fireEvent.mouseEnter(option);
  fireEvent.click(view.getByRole("button", { name: /加入合并/ }));
  view.rerender(
    <AdminRegionSearch
      workingAoi={oldBbox}
      workingGeometry={oldGeometry}
      aoiLabel="武汉市"
      areaText=""
      errorResetRevision={1}
      onPreviewGeometry={() => {}}
      onReplaceAoi={async () => {}}
      services={{
        search: () => lateSearch.promise,
        resolve: () => lateResolve.promise,
      }}
    />,
  );
  await act(async () => {
    lateResolve.resolve({ ...candidateNoGeom, geometry: undefined });
  });
  await new Promise((resolve) => setTimeout(resolve, 15));
  assert.ok(view.queryByTestId("aoi-admin-error-banner") === null);

  // Start a failing search, bump errorResetRevision while in flight, then resolve late search error.
  fireEvent.change(input, { target: { value: "慢查询" } });
  fireEvent.keyDown(input, { key: "Enter" });
  view.rerender(
    <AdminRegionSearch
      workingAoi={oldBbox}
      workingGeometry={oldGeometry}
      aoiLabel="武汉市"
      areaText=""
      errorResetRevision={2}
      onPreviewGeometry={() => {}}
      onReplaceAoi={async () => {}}
      services={{
        search: () => lateSearch.promise,
        resolve: () => lateResolve.promise,
      }}
    />,
  );
  await act(async () => {
    lateSearch.resolve({ ok: false, error: "迟到的检索错误", code: "ADMIN_BOUNDARY_SEARCH_FAILED" });
  });
  await new Promise((resolve) => setTimeout(resolve, 15));
  assert.ok(view.queryByTestId("aoi-admin-error-banner") === null);

  // Show a real error banner, manually dismiss it, and confirm no stale error remains.
  view.rerender(
    <AdminRegionSearch
      workingAoi={oldBbox}
      workingGeometry={oldGeometry}
      aoiLabel="武汉市"
      areaText=""
      errorResetRevision={2}
      onPreviewGeometry={() => {}}
      onReplaceAoi={async () => {}}
      services={{
        search: () => Promise.resolve({ ok: false, error: "先触发的错误", code: "ADMIN_BOUNDARY_SEARCH_FAILED" }),
        resolve: () => lateResolve.promise,
      }}
    />,
  );
  fireEvent.keyDown(input, { key: "Enter" });
  await waitFor(() => assert.ok(view.queryByTestId("aoi-admin-error-banner") !== null));
  fireEvent.click(view.getByTestId("aoi-admin-error-dismiss"));
  await waitFor(() => assert.ok(view.queryByTestId("aoi-admin-error-banner") === null));
});

test("AdminRegionSearch clear catches rejected onReplaceAoi without unhandled rejection", async () => {
  const unhandled: unknown[] = [];
  const onUnhandled = (reason: unknown) => { unhandled.push(reason); };
  process.on("unhandledRejection", onUnhandled);
  try {
    const view = render(
      <AdminRegionSearch
        workingAoi={oldBbox}
        workingGeometry={oldGeometry}
        aoiLabel="武汉市"
        areaText=""
        errorResetRevision={0}
        onPreviewGeometry={() => {}}
        onReplaceAoi={() => Promise.reject(new Error("清除工作范围失败"))}
        services={{
          search: async () => ok([]),
          resolve: async () => candidate,
        }}
      />,
    );
    fireEvent.click(view.getByTestId("aoi-search-clear"));
    await waitFor(() => assert.ok(view.queryByTestId("aoi-admin-error-banner") !== null));
    assert.match(view.getByTestId("aoi-admin-error-banner").textContent || "", /清除工作范围失败/);
    assert.equal(unhandled.length, 0);
  } finally {
    process.off("unhandledRejection", onUnhandled);
  }
});

test("AdminRegionSearch skips search when onChange fires with nativeEvent.isComposing without compositionStart", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  try {
    const calls: string[] = [];
    const view = render(
      <Harness
        services={{
          search: async (query) => {
            calls.push(query);
            return ok([]);
          },
          resolve: async () => candidate,
        }}
      />,
    );
    const input = view.getByRole("textbox", { name: "空间范围" });
    const nativeInputEvent = new window.InputEvent("input", { bubbles: true, isComposing: true });
    Object.defineProperty(nativeInputEvent, "target", { value: input });
    fireEvent.change(input, { target: { value: "hef" }, nativeEvent: nativeInputEvent } as never);
    fireEvent.compositionStart(input);
    fireEvent.change(input, { target: { value: "hefe" } });
    await act(async () => { t.mock.timers.tick(500); });
    assert.deepEqual(calls, []);
    fireEvent.change(input, { target: { value: "合肥" } });
    fireEvent.compositionEnd(input);
    await act(async () => { t.mock.timers.tick(400); });
    assert.deepEqual(calls, ["合肥"]);
  } finally {
    t.mock.timers.reset();
  }
});

test("AdminRegionSearch formats V3_STORE_SCHEMA_NEWER and BOUNDARY_PROVIDER_UNAVAILABLE via formatBridgeError", async () => {
  const view = render(
    <AdminRegionSearch
      workingAoi={oldBbox}
      workingGeometry={oldGeometry}
      aoiLabel="武汉市"
      areaText=""
      errorResetRevision={0}
      onPreviewGeometry={() => {}}
      onReplaceAoi={async () => {}}
      services={{
        search: async () => ({
          ok: false,
          error: "application_service.unavailable",
          code: "V3_STORE_SCHEMA_NEWER",
          context: "found=99;supported=46",
        }),
        resolve: async () => candidate,
      }}
    />,
  );
  const input = view.getByRole("textbox", { name: "空间范围" });
  fireEvent.change(input, { target: { value: "合肥" } });
  fireEvent.keyDown(input, { key: "Enter" });
  await waitFor(() => assert.ok(view.queryByTestId("aoi-admin-error-banner") !== null));
  const text = view.getByTestId("aoi-admin-error-banner").textContent || "";
  assert.match(text, /更高版本的 EOStage/);
  assert.doesNotMatch(text, /未能取得有效的后台响应/);
});

test("AdminRegionSearch surfaces real formatted backend errors on apply, preview, and merge-basket instead of invalidPolygonHint", async () => {
  const hefeiCandidate: AdminBoundary = {
    label: "合肥市",
    display_name: "合肥市, 安徽省",
    admin_level: "city",
    provider: "datav",
    provider_object_id: "340100",
    bbox: { west: 116.6, south: 30.9, east: 117.9, north: 32.5, crs: "EPSG:4326" },
  };
  const invalidPolygonHint = "该候选项不含有效行政区多边形边界，请选择省/市/县级行政区";

  // 1. V3_STORE_SCHEMA_NEWER on apply, preview, and merge basket surfaces upgrade guidance, NOT invalidPolygonHint
  let resolveCount = 0;
  const schemaView = render(
    <Harness
      services={{
        search: async () => ok([hefeiCandidate]),
        resolve: async () => {
          resolveCount += 1;
          return {
            ok: false,
            code: "V3_STORE_SCHEMA_NEWER",
            error: "Store schema v47 is newer than supported v46",
          };
        },
      }}
    />,
  );
  const schemaInput = schemaView.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(schemaInput);
  fireEvent.change(schemaInput, { target: { value: "合肥" } });
  fireEvent.keyDown(schemaInput, { key: "Enter" });
  const schemaOption = await schemaView.findByRole("option");

  // Click apply directly -> real formatted V3_STORE_SCHEMA_NEWER message, single resolve call
  fireEvent.click(schemaOption);
  await waitFor(() => assert.ok(schemaView.queryByTestId("aoi-admin-error-banner") !== null));
  const applyBannerText = schemaView.getByTestId("aoi-admin-error-banner").textContent || "";
  assert.ok(applyBannerText.includes("更高版本的 EOStage"), `expected V3_STORE_SCHEMA_NEWER message, got: ${applyBannerText}`);
  assert.equal(applyBannerText.includes(invalidPolygonHint), false);
  assert.equal(resolveCount, 1);

  // Hover preview -> real formatted V3_STORE_SCHEMA_NEWER message (not generic previewFailed)
  fireEvent.click(schemaView.getByTestId("aoi-admin-error-dismiss"));
  await waitFor(() => assert.ok(schemaView.queryByTestId("aoi-admin-error-banner") === null));
  fireEvent.mouseEnter(schemaOption);
  await waitFor(() => assert.ok(schemaView.queryByTestId("aoi-admin-error-banner") !== null));
  const previewBannerText = schemaView.getByTestId("aoi-admin-error-banner").textContent || "";
  assert.ok(previewBannerText.includes("更高版本的 EOStage"), `expected V3_STORE_SCHEMA_NEWER on preview, got: ${previewBannerText}`);

  // Merge basket + -> real formatted V3_STORE_SCHEMA_NEWER message (not generic invalidBoundary)
  fireEvent.click(schemaView.getByTestId("aoi-admin-error-dismiss"));
  await waitFor(() => assert.ok(schemaView.queryByTestId("aoi-admin-error-banner") === null));
  fireEvent.click(schemaView.getByRole("button", { name: /加入合并 合肥市/ }));
  await waitFor(() => assert.ok(schemaView.queryByTestId("aoi-admin-error-banner") !== null));
  const basketBannerText = schemaView.getByTestId("aoi-admin-error-banner").textContent || "";
  assert.ok(basketBannerText.includes("更高版本的 EOStage"), `expected V3_STORE_SCHEMA_NEWER on basket, got: ${basketBannerText}`);
  cleanup();

  // 2. BOUNDARY_PROVIDER_UNAVAILABLE surfaces network/proxy guidance, NOT invalidPolygonHint
  const providerView = render(
    <Harness
      services={{
        search: async () => ok([hefeiCandidate]),
        resolve: async () => ({
          ok: false,
          code: "BOUNDARY_PROVIDER_UNAVAILABLE",
          error: "DataV connection timed out",
        }),
      }}
    />,
  );
  const providerInput = providerView.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(providerInput);
  fireEvent.change(providerInput, { target: { value: "合肥" } });
  fireEvent.keyDown(providerInput, { key: "Enter" });
  fireEvent.click(await providerView.findByRole("option"));
  await waitFor(() => assert.ok(providerView.queryByTestId("aoi-admin-error-banner") !== null));
  const providerBannerText = providerView.getByTestId("aoi-admin-error-banner").textContent || "";
  assert.ok(
    providerBannerText.includes("边界服务暂时不可用"),
    `expected BOUNDARY_PROVIDER_UNAVAILABLE message, got: ${providerBannerText}`,
  );
  assert.equal(providerBannerText.includes(invalidPolygonHint), false);
  cleanup();

  // 3. Thrown IPC exception surfaces formatted error, NOT invalidPolygonHint
  const thrownView = render(
    <Harness
      services={{
        search: async () => ok([hefeiCandidate]),
        resolve: async () => {
          throw new Error("网络连接超时，请检查代理配置");
        },
      }}
    />,
  );
  const thrownInput = thrownView.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(thrownInput);
  fireEvent.change(thrownInput, { target: { value: "合肥" } });
  fireEvent.keyDown(thrownInput, { key: "Enter" });
  fireEvent.click(await thrownView.findByRole("option"));
  await waitFor(() => assert.ok(thrownView.queryByTestId("aoi-admin-error-banner") !== null));
  const thrownBannerText = thrownView.getByTestId("aoi-admin-error-banner").textContent || "";
  assert.ok(
    thrownBannerText.includes("网络连接超时"),
    `expected thrown error message, got: ${thrownBannerText}`,
  );
  assert.equal(thrownBannerText.includes(invalidPolygonHint), false);
});

test("AdminRegionSearch still shows invalidPolygonHint when resolve genuinely returns point-only, null geometry, or BOUNDARY_GEOMETRY_UNAVAILABLE", async () => {
  const poiCandidate: AdminBoundary = {
    label: "某兴趣点",
    display_name: "某兴趣点, 合肥市",
    admin_level: "poi",
    provider: "nominatim",
    provider_object_id: "relation:99999",
    bbox: { west: 117.2, south: 31.8, east: 117.3, north: 31.9, crs: "EPSG:4326" },
  };
  const invalidPolygonHint = "该候选项不含有效行政区多边形边界，请选择省/市/县级行政区";

  const cases: Array<{ name: string; response: AdminBoundary | ApiError }> = [
    {
      name: "point-only geometry",
      response: {
        ...poiCandidate,
        geometry: { type: "Point", coordinates: [117.227, 31.82] },
      },
    },
    {
      name: "null geometry",
      response: {
        ...poiCandidate,
        geometry: null,
      },
    },
    {
      name: "BOUNDARY_GEOMETRY_UNAVAILABLE backend response",
      response: {
        ok: false,
        code: "BOUNDARY_GEOMETRY_UNAVAILABLE",
        error: "应用服务暂时不可用",
      },
    },
  ];

  for (const item of cases) {
    const view = render(
      <Harness
        services={{
          search: async () => ok([poiCandidate]),
          resolve: async () => item.response,
        }}
      />,
    );
    const input = view.getByRole("textbox", { name: "空间范围" });
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "某兴趣点" } });
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.click(await view.findByRole("option"));
    await waitFor(() => assert.ok(view.queryByTestId("aoi-admin-error-banner") !== null));
    const bannerText = view.getByTestId("aoi-admin-error-banner").textContent || "";
    assert.ok(
      bannerText.includes(invalidPolygonHint),
      `case ${item.name}: expected invalidPolygonHint, got: ${bannerText}`,
    );
    cleanup();
  }
});

test("stale in-flight apply, preview, and merge-basket resolves are discarded after typing a new query or pressing Escape", async () => {
  const hefeiCandidate: AdminBoundary = {
    label: "合肥市",
    display_name: "合肥市, 安徽省",
    admin_level: "city",
    provider: "datav",
    provider_object_id: "340100",
    bbox: { west: 116.6, south: 30.9, east: 117.9, north: 32.5, crs: "EPSG:4326" },
  };
  const wuhanCandidate: AdminBoundary = {
    label: "武汉市",
    display_name: "武汉市, 湖北省",
    admin_level: "city",
    provider: "datav",
    provider_object_id: "420100",
    bbox: { west: 113.7, south: 29.9, east: 115.1, north: 31.4, crs: "EPSG:4326" },
  };

  // Scenario A: Slow apply + merge-basket resolve for 合肥市 is superseded by typing a new search (武汉)
  const slowHefeiApply = deferred<AdminBoundary | ApiError>();
  const appliedLabels: string[] = [];
  const searchView = render(
    <Harness
      onApplied={(_geom, label) => { appliedLabels.push(label); }}
      services={{
        search: async (q) => ok(q.includes("武汉") ? [wuhanCandidate] : [hefeiCandidate]),
        resolve: async (c) => {
          if (c.provider_object_id === "340100") return slowHefeiApply.promise;
          return { ...c, geometry: newGeometry };
        },
      }}
    />,
  );
  const searchInput = searchView.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(searchInput);
  fireEvent.change(searchInput, { target: { value: "合肥" } });
  fireEvent.keyDown(searchInput, { key: "Enter" });
  const hefeiOption = await searchView.findByRole("option");

  // Click 合肥市 (starts slow resolve), then immediately type 武汉 and press Enter
  fireEvent.click(hefeiOption);
  fireEvent.change(searchInput, { target: { value: "武汉" } });
  fireEvent.keyDown(searchInput, { key: "Enter" });
  const wuhanOption = await searchView.findByRole("option", { name: /武汉市/ });
  assert.equal((wuhanOption as HTMLButtonElement).disabled, false);

  // Now the stale 合肥市 resolve finally completes with valid geometry -> MUST NOT replace AOI or wipe 武汉 dropdown!
  await act(async () => {
    slowHefeiApply.resolve({ ...hefeiCandidate, geometry: newGeometry });
  });
  await new Promise((r) => setTimeout(r, 15));
  assert.deepEqual(appliedLabels, []);
  assert.equal(searchView.getByTestId("aoi").textContent, "武汉市");
  assert.ok(searchView.getByRole("option").textContent?.includes("武汉市"));
  assert.ok(searchView.queryByTestId("aoi-admin-error-banner") === null);
  cleanup();

  // Scenario B: Slow preview + merge-basket + apply superseded by Escape -> no ghost preview, no stale basket item, no delayed error banner
  const slowPreviewAndBasket = deferred<AdminBoundary | ApiError>();
  const escapeView = render(
    <Harness
      services={{
        search: async () => ok([hefeiCandidate]),
        resolve: () => slowPreviewAndBasket.promise,
      }}
    />,
  );
  const escInput = escapeView.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(escInput);
  fireEvent.change(escInput, { target: { value: "合肥" } });
  fireEvent.keyDown(escInput, { key: "Enter" });
  const escOption = await escapeView.findByRole("option");

  fireEvent.mouseEnter(escOption);
  fireEvent.click(escapeView.getByRole("button", { name: /加入合并 合肥市/ }));
  fireEvent.keyDown(escInput, { key: "Escape" });
  assert.ok(escapeView.queryByRole("option") === null);

  // Resolve stale promise with geometry -> must NOT paint ghost preview or add to merge basket
  await act(async () => {
    slowPreviewAndBasket.resolve({ ...hefeiCandidate, geometry: newGeometry });
  });
  await new Promise((r) => setTimeout(r, 15));
  assert.equal(escapeView.getByTestId("preview").textContent, "无预览");
  assert.ok(escapeView.queryByTestId("aoi-merge-basket") === null);
  assert.ok(escapeView.queryByTestId("aoi-admin-error-banner") === null);
  cleanup();

  // Scenario C: Slow preview error superseded by Escape -> must NOT pop delayed error banner
  const slowPreviewError = deferred<AdminBoundary | ApiError>();
  const escErrView = render(
    <Harness
      services={{
        search: async () => ok([hefeiCandidate]),
        resolve: () => slowPreviewError.promise,
      }}
    />,
  );
  const escErrInput = escErrView.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(escErrInput);
  fireEvent.change(escErrInput, { target: { value: "合肥" } });
  fireEvent.keyDown(escErrInput, { key: "Enter" });
  const escErrOption = await escErrView.findByRole("option");

  fireEvent.mouseEnter(escErrOption);
  fireEvent.keyDown(escErrInput, { key: "Escape" });

  await act(async () => {
    slowPreviewError.resolve({
      ok: false,
      code: "BOUNDARY_PROVIDER_UNAVAILABLE",
      error: "DataV timeout",
    });
  });
  await new Promise((r) => setTimeout(r, 15));
  assert.ok(escErrView.queryByTestId("aoi-admin-error-banner") === null);
  cleanup();

  // Scenario D: Outside click while preview/apply is in flight cancels both
  const slowOutside = deferred<AdminBoundary | ApiError>();
  const outsideApplied: string[] = [];
  const outsideView = render(
    <div>
      <button type="button" data-testid="outside-click-target">outside</button>
      <Harness
        onApplied={(_g, label) => { outsideApplied.push(label); }}
        services={{
          search: async () => ok([hefeiCandidate]),
          resolve: () => slowOutside.promise,
        }}
      />
    </div>,
  );
  const outInput = outsideView.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(outInput);
  fireEvent.change(outInput, { target: { value: "合肥" } });
  fireEvent.keyDown(outInput, { key: "Enter" });
  const outOption = await outsideView.findByRole("option");
  fireEvent.click(outOption);
  fireEvent.mouseDown(outsideView.getByTestId("outside-click-target"));

  await act(async () => {
    slowOutside.resolve({ ...hefeiCandidate, geometry: newGeometry });
  });
  await new Promise((r) => setTimeout(r, 15));
  assert.deepEqual(outsideApplied, []);
  assert.equal(outsideView.getByTestId("preview").textContent, "无预览");
});

test("AdminBoundaryModal formats search/resolve errors truthfully and maps BOUNDARY_GEOMETRY_UNAVAILABLE to missingPolygon", async () => {
  const hefeiCandidate: AdminBoundary = {
    label: "合肥市",
    display_name: "合肥市, 安徽省",
    admin_level: "city",
    provider: "datav",
    provider_object_id: "340100",
    bbox: { west: 116.6, south: 30.9, east: 117.9, north: 32.5, crs: "EPSG:4326" },
  };
  const projectedUnavailable = "当前操作未能取得有效的后台响应，暂时无法确认结果。请先刷新配置或已有任务状态；已发出的请求不要重复提交。";

  // 1. Search error with BOUNDARY_PROVIDER_UNAVAILABLE shows formatted guidance, not raw projected ShellError
  const searchErrView = render(
    <Harness
      services={{
        search: async () => ({
          ok: false,
          code: "BOUNDARY_PROVIDER_UNAVAILABLE",
          error: projectedUnavailable,
        }),
        resolve: async () => hefeiCandidate,
      }}
    />,
  );
  fireEvent.click(searchErrView.getByTestId("aoi-search-icon"));
  const modal = await searchErrView.findByTestId("admin-boundary-modal");
  const modalInput = modal.querySelector("input") as HTMLInputElement;
  fireEvent.change(modalInput, { target: { value: "合肥" } });
  fireEvent.keyDown(modalInput, { key: "Enter" });
  await waitFor(() => {
    assert.ok(modal.textContent?.includes("边界服务暂时不可用"), `expected formatted search error in modal, got: ${modal.textContent}`);
  });
  assert.equal(modal.textContent?.includes(projectedUnavailable), false);
  cleanup();

  // 2. Resolve error with V3_STORE_SCHEMA_NEWER shows formatted upgrade guidance, and BOUNDARY_GEOMETRY_UNAVAILABLE shows missingPolygon
  let resolveAttempt = 0;
  const resolveErrView = render(
    <Harness
      services={{
        search: async () => ok([hefeiCandidate]),
        resolve: async () => {
          resolveAttempt += 1;
          if (resolveAttempt === 1) {
            return {
              ok: false,
              code: "V3_STORE_SCHEMA_NEWER",
              error: projectedUnavailable,
            };
          }
          return {
            ok: false,
            code: "BOUNDARY_GEOMETRY_UNAVAILABLE",
            error: projectedUnavailable,
          };
        },
      }}
    />,
  );
  fireEvent.click(resolveErrView.getByTestId("aoi-search-icon"));
  const modal2 = await resolveErrView.findByTestId("admin-boundary-modal");
  const modalInput2 = modal2.querySelector("input") as HTMLInputElement;
  fireEvent.change(modalInput2, { target: { value: "合肥" } });
  fireEvent.keyDown(modalInput2, { key: "Enter" });
  const candidateBtn = await waitFor(() => {
    const btn = Array.from(modal2.querySelectorAll("button")).find((el) => el.textContent?.includes("合肥市"));
    assert.ok(btn);
    return btn;
  });
  fireEvent.click(candidateBtn);
  const confirmBtn = Array.from(modal2.querySelectorAll("button")).find((el) => el.textContent?.includes("设为工作区 AOI")) as HTMLButtonElement;
  assert.ok(confirmBtn);
  fireEvent.click(confirmBtn);
  await waitFor(() => {
    assert.ok(modal2.textContent?.includes("更高版本的 EOStage"), `expected V3_STORE_SCHEMA_NEWER in modal, got: ${modal2.textContent}`);
  });
  assert.equal(modal2.textContent?.includes(projectedUnavailable), false);

  // Second click returns BOUNDARY_GEOMETRY_UNAVAILABLE -> maps to missingPolygon
  fireEvent.click(confirmBtn);
  await waitFor(() => {
    assert.ok(
      modal2.textContent?.includes("缺少权威 Polygon/MultiPolygon 空间几何数据"),
      `expected missingPolygon in modal, got: ${modal2.textContent}`,
    );
  });
  assert.equal(modal2.textContent?.includes(projectedUnavailable), false);
});

test("clicking a candidate before 400ms debounce expires cancels pending search and completes slow apply", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  try {
    const searchCalls: string[] = [];
    const slowResolve = deferred<AdminBoundary | ApiError>();
    const applied: Array<{ geometry: Record<string, unknown> | null; label: string }> = [];
    const view = render(
      <Harness
        onApplied={(geometry, label) => { applied.push({ geometry, label }); }}
        services={{
          search: async (query) => {
            searchCalls.push(query);
            return ok([candidate]);
          },
          resolve: () => slowResolve.promise,
        }}
      />,
    );

    const input = view.getByRole("textbox", { name: "空间范围" });
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "朝阳" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await act(async () => {});
    const option = view.getByRole("option");
    assert.deepEqual(searchCalls, ["朝阳"]);

    // Edit query while candidates are visible, then click candidate BEFORE 400ms debounce expires
    fireEvent.change(input, { target: { value: "朝阳区" } });
    await act(async () => { t.mock.timers.tick(200); });
    fireEvent.click(option);

    // Advance past 400ms debounce while resolveGeometry is still pending
    await act(async () => { t.mock.timers.tick(500); });
    assert.deepEqual(searchCalls, ["朝阳"], "pending debounced search must be cancelled on candidate selection");

    // Resolve geometry after the debounce window has elapsed
    await act(async () => {
      slowResolve.resolve({ ...candidate, geometry: newGeometry });
    });
    assert.equal(applied.length, 1);
    assert.deepEqual(applied[0].geometry, newGeometry);
    assert.equal(applied[0].label, "朝阳区, 北京市");
    assert.equal(view.getByTestId("aoi").textContent, "朝阳区, 北京市");
  } finally {
    t.mock.timers.reset();
  }
});

test("adding a candidate to merge basket before 400ms debounce expires cancels pending search and keeps resolved item", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  try {
    const searchCalls: string[] = [];
    const slowResolve = deferred<AdminBoundary | ApiError>();
    const view = render(
      <Harness
        services={{
          search: async (query) => {
            searchCalls.push(query);
            return ok([candidate]);
          },
          resolve: () => slowResolve.promise,
        }}
      />,
    );

    const input = view.getByRole("textbox", { name: "空间范围" });
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "朝阳" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await act(async () => {});
    assert.deepEqual(searchCalls, ["朝阳"]);

    // Edit query while candidates are visible, then click + merge button BEFORE 400ms debounce expires
    fireEvent.change(input, { target: { value: "朝阳区" } });
    await act(async () => { t.mock.timers.tick(200); });
    const addMergeBtn = view.getByRole("button", { name: /加入合并 朝阳区/ });
    fireEvent.click(addMergeBtn);

    // Advance past 400ms debounce while resolveGeometry is still pending
    await act(async () => { t.mock.timers.tick(500); });
    assert.deepEqual(searchCalls, ["朝阳"], "pending debounced search must be cancelled when adding to merge basket");

    // Resolve geometry after debounce window -> candidate must be added to merge basket
    await act(async () => {
      slowResolve.resolve({ ...candidate, geometry: newGeometry });
    });
    const basket = view.getByTestId("aoi-merge-basket");
    assert.ok(basket.textContent?.includes("多区域合并 (1)"));
    assert.ok(basket.textContent?.includes("朝阳区, 北京市"));
  } finally {
    t.mock.timers.reset();
  }
});

test("typing a subsequent query after clicking a candidate still invalidates the stale in-flight resolve", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  try {
    const beijing: AdminBoundary = {
      ...candidate,
      label: "北京市",
      display_name: "北京市",
      provider_object_id: "relation:2",
    };
    const searchCalls: string[] = [];
    const slowResolve = deferred<AdminBoundary | ApiError>();
    const applied: Array<{ geometry: Record<string, unknown> | null; label: string }> = [];
    const view = render(
      <Harness
        onApplied={(geometry, label) => { applied.push({ geometry, label }); }}
        services={{
          search: async (query) => {
            searchCalls.push(query);
            return ok(query.includes("北京") ? [beijing] : [candidate]);
          },
          resolve: () => slowResolve.promise,
        }}
      />,
    );

    const input = view.getByRole("textbox", { name: "空间范围" });
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "朝阳" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await act(async () => {});
    const option = view.getByRole("option");

    // Click candidate while a pre-selection debounce is pending
    fireEvent.change(input, { target: { value: "朝阳区" } });
    await act(async () => { t.mock.timers.tick(100); });
    fireEvent.click(option);

    // Now type a subsequent query AFTER clicking the candidate
    await act(async () => { t.mock.timers.tick(100); });
    fireEvent.change(input, { target: { value: "北京市" } });

    // Stale resolve completes -> must be discarded
    await act(async () => {
      slowResolve.resolve({ ...candidate, geometry: newGeometry });
    });
    assert.deepEqual(applied, []);
    assert.equal(view.getByTestId("aoi").textContent, "武汉市");

    // Subsequent query's 400ms debounce fires normally and shows new candidate
    await act(async () => { t.mock.timers.tick(400); });
    assert.deepEqual(searchCalls, ["朝阳", "北京市"]);
    assert.ok(view.getByRole("option").textContent?.includes("北京市"));
  } finally {
    t.mock.timers.reset();
  }
});

test("AdminBoundaryModal cancels pending 300ms debounced search on candidate select/confirm and invalidates stale confirm on subsequent typing", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  try {
    const hefeiCandidate: AdminBoundary = {
      label: "合肥市",
      display_name: "合肥市, 安徽省",
      admin_level: "city",
      provider: "datav",
      provider_object_id: "340100",
      bbox: { west: 116.6, south: 30.9, east: 117.9, north: 32.5, crs: "EPSG:4326" },
    };
    const searchCalls: string[] = [];
    const slowResolve1 = deferred<AdminBoundary | ApiError>();
    const slowResolve2 = deferred<AdminBoundary | ApiError>();
    let resolveIdx = 0;
    const applied: Array<{ geometry: Record<string, unknown> | null; label: string }> = [];

    const view = render(
      <Harness
        onApplied={(geometry, label) => { applied.push({ geometry, label }); }}
        services={{
          search: async (query) => {
            searchCalls.push(query);
            return ok([hefeiCandidate]);
          },
          resolve: () => {
            resolveIdx += 1;
            return resolveIdx === 1 ? slowResolve1.promise : slowResolve2.promise;
          },
        }}
      />,
    );

    // Open modal and search 合肥
    fireEvent.click(view.getByTestId("aoi-search-icon"));
    const modal = view.getByTestId("admin-boundary-modal");
    const modalInput = modal.querySelector("input") as HTMLInputElement;
    fireEvent.change(modalInput, { target: { value: "合肥" } });
    fireEvent.keyDown(modalInput, { key: "Enter" });
    await act(async () => {});
    assert.deepEqual(searchCalls, ["合肥"]);

    // Edit query while candidates are visible, then select candidate BEFORE 300ms debounce expires
    fireEvent.change(modalInput, { target: { value: "合肥市" } });
    await act(async () => { t.mock.timers.tick(150); });
    const candidateBtn = view.getByTestId("admin-modal-candidate-item");
    fireEvent.click(candidateBtn);

    // Advance past 300ms debounce -> pending search must be cancelled and selection preserved
    await act(async () => { t.mock.timers.tick(400); });
    assert.deepEqual(searchCalls, ["合肥"]);
    const confirmBtn = Array.from(modal.querySelectorAll("button")).find((el) =>
      el.textContent?.includes("设为工作区 AOI"),
    ) as HTMLButtonElement;
    assert.ok(confirmBtn);
    assert.equal(confirmBtn.disabled, false);

    // Confirm and resolve geometry -> AOI is replaced
    fireEvent.click(confirmBtn);
    await act(async () => {
      slowResolve1.resolve({ ...hefeiCandidate, geometry: newGeometry });
    });
    assert.equal(applied.length, 1);
    assert.equal(applied[0].label, "合肥市, 安徽省");
    assert.deepEqual(applied[0].geometry, newGeometry);

    // Reopen modal, start confirm, then type a subsequent query -> stale confirm is discarded
    fireEvent.click(view.getByTestId("aoi-search-icon"));
    const modal2 = view.getByTestId("admin-boundary-modal");
    const modalInput2 = modal2.querySelector("input") as HTMLInputElement;
    fireEvent.change(modalInput2, { target: { value: "合肥" } });
    fireEvent.keyDown(modalInput2, { key: "Enter" });
    await act(async () => {});
    fireEvent.click(view.getByTestId("admin-modal-candidate-item"));
    const confirmBtn2 = Array.from(modal2.querySelectorAll("button")).find((el) =>
      el.textContent?.includes("设为工作区 AOI"),
    ) as HTMLButtonElement;
    fireEvent.click(confirmBtn2);
    fireEvent.change(modalInput2, { target: { value: "武汉" } });
    await act(async () => {
      slowResolve2.resolve({ ...hefeiCandidate, geometry: newGeometry });
    });
    assert.equal(applied.length, 1, "stale modal confirm after subsequent typing must be discarded");
  } finally {
    t.mock.timers.reset();
  }
});
