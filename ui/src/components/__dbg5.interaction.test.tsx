import "../test-utils/setup-dom";
import test from "node:test";
import React from "react";
import { render, cleanup, fireEvent } from "../test-utils/render-harness";
import { waitFor, within } from "@testing-library/react";
import { resetMapLayerStoreForTest, syncDerivedMapLayers } from "../lib/mapLayerStore";
import { WorkbenchMap } from "./WorkbenchMap";
import type { GeodataRasterOverlaySpec, WorkbenchDrawMode } from "./WorkbenchMap";

const bbox = { west: 110, south: 30, east: 111, north: 31 };
const overlay: GeodataRasterOverlaySpec = { id: "geodata-1", bbox, previewDataUrl: null, tileUrlTemplate: null, maxZoom: 20 };

test("dbg 3d preview via direct map", async () => {
  resetMapLayerStoreForTest();
  syncDerivedMapLayers("manual", [
    { id: "preview:preview-1", kind: "preview", group: "overlay", origin: "preview", title: "Preview", persistence: "ephemeral", visible: true, opacity: 1, pinned: false, removable: false, reorderable: true, swipeEligible: false, status: "ready", capabilities: { flat: true, globe: true }, legend: {}, source: { bbox, imageUrl: "data:image/png;base64,AA==" } },
  ]);
  const view: any = render(<WorkbenchMap declutter chrome="panel" bbox={bbox} aoiBbox={bbox} aoiName="A" scenes={[]} layerKey="osm" tiandituToken="" drawMode="rect" drawActive={false} onLayerChange={() => {}} onDrawModeChange={() => {}} onDrawActiveChange={() => {}} onClearLayers={() => {}} onRectDraw={() => {}} onPolygonDraw={() => {}} onPointDraw={() => {}} globeRuntimeLoader={async () => ({ state: { styles: [], sources: new Map(), layers: new Map(), layouts: new Map(), options: [], terrain: null, fits: [], moves: [] }, setMap: () => {}, jumpTo: () => {}, centerAt: () => {}, remove: () => {} } as any)} globeToggleEnabled pinnedPreviews={[]} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => {});
  cleanup();
});
