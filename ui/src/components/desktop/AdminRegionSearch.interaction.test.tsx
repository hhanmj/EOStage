import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { AdminRegionSearch } from "./AdminRegionSearch";
import type { AdminBoundary, AdminBoundaryResult, Bbox } from "../../lib/bridge";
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

function Harness({ services, onApplied }: {
  services: {
    search: (query: string, limit: number) => Promise<AdminBoundaryResult>;
    resolve: (value: AdminBoundary) => Promise<AdminBoundary>;
  };
  onApplied?: (geometry: Record<string, unknown> | null, label: string) => void;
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
        onApplied?.(geometry, label);
        setAoi(tuple ? {
          geometry: geometry!,
          bbox: { west: tuple[0], south: tuple[1], east: tuple[2], north: tuple[3], crs: "EPSG:4326" },
          label,
        } : { geometry: null!, bbox: null!, label });
      }}
    />
    <output data-testid="preview">{preview ? "虚线预览" : "无预览"}</output>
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
    for (const [locale, expected] of [
      ["zh-CN", "来源：OSM 行政区划"],
      ["en", "Source: OSM Boundaries"],
      ["ja", "出典：OSM 行政境界"],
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
      assert.ok(header.textContent?.includes(expected), `expected ${expected} in ${header.textContent}`);
      assert.equal(header.textContent?.includes("OpenStreetMap"), false);
      cleanup();
    }
  } finally {
    setCurrentLocale("zh-CN");
  }
});

test("search dropdown history row has + merge button that queues without replacing, and merge-apply produces valid unioned Polygon", async () => {
  clearAoiSearchHistory();
  const luanGeom = {
    type: "Polygon",
    coordinates: [[[116.0, 31.0], [117.01, 31.0], [117.01, 32.0], [116.0, 32.0], [116.0, 31.0]]],
  };
  const hefeiGeom = {
    type: "MultiPolygon",
    coordinates: [[[[117.0, 31.0], [118.0, 31.0], [118.0, 32.0], [117.0, 32.0], [117.0, 31.0]]]],
  };
  saveAoiSearchHistory({
    label: "六安市",
    bbox: { west: 116.0, south: 31.0, east: 117.01, north: 32.0 },
    geometry: luanGeom,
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

  const applied: Array<{ geometry: Record<string, unknown> | null; label: string }> = [];
  const view = render(<Harness
    services={{
      search: async () => ok([hefeiCandidate]),
      resolve: async (value) => value,
    }}
    onApplied={(geometry, label) => {
      applied.push({ geometry, label });
    }}
  />);

  const input = view.getByRole("textbox", { name: "空间范围" });
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: "合肥" } });
  fireEvent.keyDown(input, { key: "Enter" });

  // History row inside dropdown has both + merge button and delete button
  const historyRow = await view.findByTestId("aoi-candidates-history-item");
  const mergeHistoryBtn = historyRow.querySelector('button[aria-label="合并历史范围 六安市"]') as HTMLButtonElement | null;
  const deleteHistoryBtn = historyRow.querySelector('button[aria-label="删除历史记录 六安市"]') as HTMLButtonElement | null;
  assert.ok(mergeHistoryBtn, "history row inside search dropdown must have + merge button");
  assert.ok(deleteHistoryBtn, "history row inside search dropdown must have delete button");

  // Clicking + on history row adds to merge basket WITHOUT replacing current AOI
  fireEvent.click(mergeHistoryBtn);
  assert.equal(applied.length, 0, "clicking + on history must not immediately replace current AOI");
  assert.equal(view.getByTestId("aoi").textContent, "武汉市");
  assert.ok(view.getByTestId("aoi-merge-basket").textContent?.includes("多区域合并 (1)"));

  // Add second region (合肥市) from search results
  const addSearchMergeBtn = view.getByRole("button", { name: /加入合并 合肥市/ });
  fireEvent.click(addSearchMergeBtn);
  await waitFor(() => {
    assert.ok(view.getByTestId("aoi-merge-basket").textContent?.includes("多区域合并 (2)"));
  });

  // Click 一键合并应用
  fireEvent.click(view.getByTestId("aoi-merge-apply-btn"));
  await waitFor(() => assert.equal(applied.length, 1));
  assert.equal(applied[0].label, "六安市 + 合肥市");
  assert.equal(applied[0].geometry?.type, "Polygon");
  const coords = applied[0].geometry?.coordinates as number[][][];
  assert.equal(coords.length, 1);
  assert.deepEqual(coords[0][0], coords[0][coords[0].length - 1]);
  clearAoiSearchHistory();
});
