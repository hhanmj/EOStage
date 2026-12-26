import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { DataSourceCatalogModal } from "./DataSourceCatalogModal";
import { GlobalCommandPalette } from "./GlobalCommandPalette";
import { clearPinnedSources } from "../../lib/dataSourceCatalogFacets";
import type { SourceDescriptor } from "../../shell/api/types";
import type {
  OpenScienceFilesResponse,
  OpenScienceInvoker,
  OpenScienceSearchResponse,
} from "../../lib/openScienceBridge";

function makeSource(resourceId: string, name: string, family = "dem"): SourceDescriptor {
  return {
    resource_id: resourceId,
    name,
    display_name: name,
    family,
    provider: "test",
    capabilities: [],
  } as unknown as SourceDescriptor;
}

const SAMPLE_SOURCES: SourceDescriptor[] = [
  makeSource("science.sentinel-1.slc.v1", "Sentinel-1", "sar"),
  makeSource("dem.cop30.v1", "Copernicus DEM 30m", "dem"),
  makeSource("dem.nisar-dem.v1", "NISAR DEM 30m", "dem"),
  makeSource("dem.srtm-gl1.v1", "SRTM 30m", "dem"),
];

test.afterEach(() => {
  cleanup();
  clearPinnedSources();
});

test("DataSourceCatalogModal displays vertical datum badges and collapsible scientific facets", () => {
  const view = render(
    <DataSourceCatalogModal
      isOpen
      availableSources={SAMPLE_SOURCES}
      activeResourceId="science.sentinel-1.slc.v1"
      onClose={() => {}}
      onSelectSource={() => {}}
    />
  );

  // Switch to DEM / Topography category
  fireEvent.click(view.getByTestId("catalog-nav-primary-dem"));

  // Vertical datum badges render accurately for NISAR DEM, COP30, and SRTM
  const nisarDatum = view.getByTestId("catalog-datum-badge-dem.nisar-dem.v1");
  assert.match(nisarDatum.textContent ?? "", /WGS84 椭球高/);

  const cop30Datum = view.getByTestId("catalog-datum-badge-dem.cop30.v1");
  assert.match(cop30Datum.textContent ?? "", /EGM2008/);

  const srtmDatum = view.getByTestId("catalog-datum-badge-dem.srtm-gl1.v1");
  assert.match(srtmDatum.textContent ?? "", /EGM96/);

  // Scientific facets panel is collapsed by default
  assert.equal(view.queryByTestId("catalog-scientific-facets-panel"), null);

  // Expand scientific facets and filter by WGS84 Ellipsoid
  fireEvent.click(view.getByTestId("catalog-scientific-facets-toggle"));
  assert.ok(view.getByTestId("catalog-scientific-facets-panel"));

  fireEvent.click(view.getByTestId("catalog-facet-datum-wgs84_ellipsoid"));

  // Active facet badge shows 1, NISAR DEM remains visible, while EGM2008 COP30 is filtered out
  assert.equal(view.getByTestId("catalog-scientific-facets-count").textContent?.trim(), "1");
  assert.ok(view.getByTestId("catalog-datum-badge-dem.nisar-dem.v1"));
  assert.equal(view.queryByTestId("catalog-datum-badge-dem.cop30.v1"), null);

  // Reset datum facet to all restores COP30
  fireEvent.click(view.getByTestId("catalog-facet-datum-all"));
  assert.ok(view.getByTestId("catalog-datum-badge-dem.cop30.v1"));
});

test("DataSourceCatalogModal supports pinning datasets, popular chips, and 2-4 side-by-side comparison drawer with Escape hierarchy", () => {
  let closeCount = 0;
  const selectedIds: string[] = [];

  const view = render(
    <DataSourceCatalogModal
      isOpen
      availableSources={SAMPLE_SOURCES}
      activeResourceId="science.sentinel-1.slc.v1"
      onClose={() => {
        closeCount += 1;
      }}
      onSelectSource={(rid) => {
        selectedIds.push(rid);
      }}
    />
  );

  // Popular chip jumps to COP30 DEM in primary-dem
  fireEvent.click(view.getByTestId("catalog-popular-chip-dem.cop30.v1"));
  assert.ok(view.getByTestId("catalog-datum-badge-dem.cop30.v1"));
  assert.ok(view.getByTestId("catalog-datum-badge-dem.nisar-dem.v1"));

  // Pin COP30 and toggle "Pinned" filter
  fireEvent.click(view.getByTestId("catalog-pin-btn-dem.cop30.v1"));
  const pinnedChip = view.getByTestId("catalog-pinned-filter-chip");
  assert.match(pinnedChip.textContent ?? "", /1/);
  fireEvent.click(pinnedChip);
  assert.ok(view.getByTestId("catalog-datum-badge-dem.cop30.v1"));
  assert.equal(view.queryByTestId("catalog-datum-badge-dem.srtm-gl1.v1"), null);

  // Un-filter pinned so we can add 2 datasets to comparison
  fireEvent.click(pinnedChip);

  fireEvent.click(view.getByTestId("catalog-compare-btn-dem.cop30.v1"));
  fireEvent.click(view.getByTestId("catalog-compare-btn-dem.nisar-dem.v1"));

  const compareBar = view.getByTestId("catalog-comparison-bar");
  assert.ok(compareBar);
  const openCompareBtn = view.getByTestId("catalog-open-comparison-btn") as HTMLButtonElement;
  assert.equal(openCompareBtn.disabled, false);

  // Open side-by-side comparison drawer
  fireEvent.click(openCompareBtn);
  const drawer = view.getByTestId("catalog-comparison-drawer");
  assert.ok(drawer);
  assert.ok(view.getByTestId("catalog-compare-col-dem.cop30.v1"));
  assert.ok(view.getByTestId("catalog-compare-col-dem.nisar-dem.v1"));
  assert.match(drawer.textContent ?? "", /EGM2008/);
  assert.match(drawer.textContent ?? "", /WGS84 椭球高/);

  // Escape closes comparison drawer FIRST without closing the modal
  fireEvent.keyDown(window, { key: "Escape", bubbles: true });
  assert.equal(view.queryByTestId("catalog-comparison-drawer"), null);
  assert.equal(closeCount, 0);

  // Re-open comparison drawer and select NISAR DEM directly from comparison column
  fireEvent.click(view.getByTestId("catalog-open-comparison-btn"));
  fireEvent.click(view.getByTestId("catalog-compare-use-dem.nisar-dem.v1"));
  assert.deepEqual(selectedIds, ["dem.nisar-dem.v1"]);
  assert.equal(closeCount, 1);
});

test("DataSourceCatalogModal Open Science tab supports federated search, bbox toggle, lazy file manifest, STAC Index browse, and error retry", async () => {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = [];
  let shouldFailNext = false;

  const mockSearchResponse: OpenScienceSearchResponse = {
    hits: [
      {
        source: "zenodo",
        id: "zenodo-9001",
        doi: "10.5281/zenodo.9001",
        title: "Global InSAR Deformation Benchmark Dataset",
        description: "Multi-track interferometric ground motion benchmark archive.",
        authors: ["A. Researcher"],
        publisher: "Zenodo",
        publication_year: 2025,
        license: "CC-BY-4.0",
        landing_url: null,
        bbox: [116.0, 39.5, 117.0, 40.5],
        vertical_datum: "WGS84",
        file_count: 2,
        total_size_bytes: 5_242_880,
        files_loaded: false,
        files: [],
        tags: ["insar", "sar"],
      },
    ],
    total: 1,
    per_source_status: [
      { source: "datacite", ok: true, hit_count: 0, total_available: 0, elapsed_ms: 20, error: null },
      { source: "zenodo", ok: true, hit_count: 1, total_available: 1, elapsed_ms: 45, error: null },
    ],
    warnings: [],
  };

  const mockFilesResponse: OpenScienceFilesResponse = {
    doi_or_id: "10.5281/zenodo.9001",
    source: "zenodo",
    resolved_repo: "zenodo:9001",
    files: [
      {
        name: "beijing_los_velocity.tif",
        size_bytes: 3_145_728,
        download_url: "",
        mime_type: "image/tiff",
      },
    ],
  };

  const mockInvoker: OpenScienceInvoker = async <T,>(
    command: string,
    args?: Record<string, unknown>
  ): Promise<T> => {
    calls.push({ command, args });
    if (shouldFailNext) {
      shouldFailNext = false;
      throw new Error("Simulated network timeout");
    }
    if (command === "open_science_resolve_files") {
      return mockFilesResponse as T;
    }
    return mockSearchResponse as T;
  };

  const view = render(
    <DataSourceCatalogModal
      isOpen
      availableSources={SAMPLE_SOURCES}
      activeResourceId="science.sentinel-1.slc.v1"
      workingBbox={{ west: 116.1, south: 39.6, east: 116.8, north: 40.2 }}
      openScienceInvoker={mockInvoker}
      onClose={() => {}}
      onSelectSource={() => {}}
    />
  );

  // Switch to Open Science tab
  fireEvent.click(view.getByTestId("catalog-nav-open-science"));
  assert.ok(view.getByTestId("open-science-discovery-panel"));
  assert.ok(view.getByTestId("open-science-prompt-state"));

  // Toggle AOI bbox & enter query
  fireEvent.click(view.getByTestId("open-science-bbox-toggle"));
  const queryInput = view.getByTestId("open-science-query-input");
  fireEvent.change(queryInput, { target: { value: "insar subsidence" } });

  await act(async () => {
    fireEvent.click(view.getByTestId("open-science-search-submit-btn"));
  });

  // Verify IPC payload included query and working bbox
  assert.equal(calls[0]?.command, "open_science_search");
  const firstReq = (calls[0]?.args as { request: Record<string, unknown> }).request;
  assert.equal(firstReq.query, "insar subsidence");
  assert.deepEqual(firstReq.bbox, [116.1, 39.6, 116.8, 40.2]);

  // Verify hit card renders DOI, publisher, license, and lazy file manifest expansion
  const hitCard = view.getByTestId("open-science-hit-zenodo-9001");
  assert.match(hitCard.textContent ?? "", /Global InSAR Deformation Benchmark Dataset/);
  assert.match(hitCard.textContent ?? "", /10\.5281\/zenodo\.9001/);
  assert.match(hitCard.textContent ?? "", /CC-BY-4\.0/);

  await act(async () => {
    fireEvent.click(view.getByTestId("open-science-files-toggle-zenodo-9001"));
  });
  const filesList = view.getByTestId("open-science-files-list-zenodo-9001");
  assert.match(filesList.textContent ?? "", /beijing_los_velocity\.tif/);

  // Test STAC Index quick-browse button
  await act(async () => {
    fireEvent.click(view.getByTestId("open-science-browse-stac-btn"));
  });
  const stacCall = calls.find(
    (c) =>
      c.command === "open_science_search" &&
      Array.isArray((c.args as { request: { sources?: string[] } }).request.sources) &&
      (c.args as { request: { sources: string[] } }).request.sources.length === 1 &&
      (c.args as { request: { sources: string[] } }).request.sources[0] === "stac_index"
  );
  assert.ok(stacCall, "expected STAC Index quick-browse request");

  // Test graceful error state + retry
  shouldFailNext = true;
  await act(async () => {
    fireEvent.click(view.getByTestId("open-science-search-submit-btn"));
  });
  const errBox = view.getByTestId("open-science-error-state");
  assert.match(errBox.textContent ?? "", /Simulated network timeout/);

  await act(async () => {
    fireEvent.click(view.getByTestId("open-science-retry-btn"));
  });
  assert.ok(view.getByTestId("open-science-hit-zenodo-9001"));
});

test("GlobalCommandPalette matches bilingual remote sensing synonyms and offers zero-result Open Science fallback", () => {
  const openScienceQueries: string[] = [];

  const view = render(
    <GlobalCommandPalette
      open
      onSearchOpenScience={(q) => {
        openScienceQueries.push(q);
      }}
    />
  );

  const input = view.getByTestId("command-palette-search-input");

  // Bilingual synonym: "高程" matches DEM catalog sources
  fireEvent.change(input, { target: { value: "高程" } });
  const demMatches = view
    .getByTestId("command-palette-results")
    .querySelectorAll('[data-testid^="command-palette-item-cmd-source-dem."]');
  assert.ok(demMatches.length >= 2, `expected >= 2 DEM sources for 高程, got ${demMatches.length}`);

  // Bilingual synonym: "subsidence" matches InSAR / Sentinel-1 sources
  fireEvent.change(input, { target: { value: "subsidence" } });
  const insarMatches = view
    .getByTestId("command-palette-results")
    .querySelectorAll('[role="option"]');
  assert.ok(insarMatches.length >= 1, "expected matches for subsidence");

  // Zero-result query triggers Open Science federated fallback button
  fireEvent.change(input, { target: { value: "cryosphere_zenodo_xyz_2026" } });
  assert.ok(view.getByTestId("command-palette-empty"));
  const fallbackBtn = view.getByTestId("command-palette-open-science-fallback");
  assert.match(fallbackBtn.textContent ?? "", /cryosphere_zenodo_xyz_2026/);

  fireEvent.click(fallbackBtn);
  assert.deepEqual(openScienceQueries, ["cryosphere_zenodo_xyz_2026"]);
});
