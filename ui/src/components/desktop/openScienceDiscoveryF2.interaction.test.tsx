import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { DataSourceCatalogModal } from "./DataSourceCatalogModal";
import { GlobalCommandPalette } from "./GlobalCommandPalette";
import {
  clearPinnedSources,
  PINNED_CATALOG_SOURCES_STORAGE_KEY,
} from "../../lib/dataSourceCatalogFacets";
import type { SourceDescriptor } from "../../shell/api/types";
import type {
  ArcgisLayerQueryResult,
  OpenScienceFilesResponse,
  OpenScienceInvoker,
  OpenScienceSearchResponse,
  OwidMaterializedResult,
} from "../../lib/openScienceBridge";
import { unifiedMapLayerStore } from "../../lib/mapLayers/unifiedMapLayerStore";
import { UNIFIED_ANCHOR_VECTOR_TOP } from "../../lib/mapLayers/unifiedTypes";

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

  // [P1-6] Regression: partial-word queries must not false-match short synonyms and must reach fallback
  for (const query of ["gemini_unrelated_2026", "podcast_unrelated_2026"]) {
    fireEvent.change(input, { target: { value: query } });
    assert.ok(view.getByTestId("command-palette-empty"), `expected empty state for "${query}"`);
    assert.ok(
      view.getByTestId("command-palette-open-science-fallback"),
      `expected Open Science fallback for "${query}"`
    );
  }
});

test("[P1-2][P1-3][P1-4][P2-3] OpenScienceDiscoveryPanel guards async races, ShellError objects, unsafe URLs, DOI copy feedback, and DataCite file resolution", async () => {
  const unsafeJsUrl = ["javascript", "alert(1)"].join(":");
  const unsafeHttpUrl = ["http", "//example.com/data.tif"].join(":");
  const safeHttpsZenodoUrl = ["https", "//zenodo.org/records/1001"].join(":");
  const safeHttpsFileUrl = ["https", "//zenodo.org/records/1001/files/vel.tif"].join(":");
  const pangaeaLandingUrl = ["https", "//doi.pangaea.de/10.1594/PANGAEA.999999"].join(":");

  // 1. Out-of-order search resolution: first search resolves AFTER second search and must be discarded
  const pendingSearches: Array<{
    query: string;
    resolve: (value: OpenScienceSearchResponse) => void;
  }> = [];
  let resolveFilesCalls = 0;
  let resolvePendingFiles: ((value: OpenScienceFilesResponse) => void) | null = null;
  let throwShellErrorNext = false;

  const mockInvoker: OpenScienceInvoker = async <T,>(
    command: string,
    args?: Record<string, unknown>
  ): Promise<T> => {
    if (throwShellErrorNext) {
      throwShellErrorNext = false;
      throw {
        code: "OPEN_SCIENCE_UNSUPPORTED_REPO",
        message_key: "open_science.unsupported_repository",
        context: "pangaea archive",
      };
    }
    if (command === "open_science_resolve_files") {
      resolveFilesCalls += 1;
      return new Promise<T>((resolve) => {
        resolvePendingFiles = resolve as (value: OpenScienceFilesResponse) => void;
      });
    }
    const req = (args as { request: { query: string } }).request;
    return new Promise<T>((resolve) => {
      pendingSearches.push({
        query: req.query,
        resolve: resolve as (value: OpenScienceSearchResponse) => void,
      });
    });
  };

  // Mock clipboard for DOI copy feedback
  let copiedText = "";
  const originalClipboard = navigator.clipboard;
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        copiedText = text;
      },
    },
  });

  try {
    const view = render(
      <DataSourceCatalogModal
        isOpen
        initialCategory="open-science"
        availableSources={SAMPLE_SOURCES}
        activeResourceId="science.sentinel-1.slc.v1"
        openScienceInvoker={mockInvoker}
        onClose={() => {}}
        onSelectSource={() => {}}
      />
    );

    const queryInput = view.getByTestId("open-science-query-input");

    // Fire search #1 ("older-query")
    fireEvent.change(queryInput, { target: { value: "older-query" } });
    fireEvent.click(view.getByTestId("open-science-search-submit-btn"));

    // Fire search #2 ("newer-query") via form submit (Enter) while #1 is still in-flight
    fireEvent.change(queryInput, { target: { value: "newer-query" } });
    const form = queryInput.closest("form");
    assert.ok(form);
    fireEvent.submit(form);

    assert.equal(pendingSearches.length, 2);

    // Resolve #2 FIRST
    await act(async () => {
      pendingSearches[1].resolve({
        hits: [
          {
            source: "zenodo",
            id: "zenodo-1001",
            doi: "10.5281/zenodo.1001",
            title: "Newer Valid Hit",
            description: "Safe HTTPS landing URL",
            authors: ["B. Author"],
            publisher: "Zenodo",
            publication_year: 2026,
            license: "CC-BY-4.0",
            landing_url: safeHttpsZenodoUrl,
            bbox: null,
            vertical_datum: null,
            file_count: 2,
            total_size_bytes: 1024,
            files_loaded: false,
            files: [],
            tags: [],
          },
          {
            source: "datacite",
            id: "datacite-unsafe",
            doi: "10.1594/PANGAEA.999999",
            title: "Unsafe URL & Non-Resolvable DataCite Hit",
            description: "Has javascript: landing URL and is not Zenodo/Figshare",
            authors: [],
            publisher: "PANGAEA",
            publication_year: 2025,
            license: null,
            landing_url: unsafeJsUrl,
            bbox: null,
            vertical_datum: null,
            file_count: 0,
            total_size_bytes: null,
            files_loaded: false,
            files: [],
            tags: [],
          },
          {
            source: "figshare",
            id: "figshare-http",
            doi: "10.6084/m9.figshare.777",
            title: "Insecure HTTP Landing URL Hit",
            description: "Has http:// landing URL",
            authors: [],
            publisher: "Figshare",
            publication_year: 2025,
            license: null,
            landing_url: unsafeHttpUrl,
            bbox: null,
            vertical_datum: null,
            file_count: 0,
            total_size_bytes: null,
            files_loaded: false,
            files: [],
            tags: [],
          },
          {
            source: "datacite",
            id: "datacite-pangaea-https",
            doi: "10.1594/PANGAEA.999999",
            title: "PANGAEA HTTPS Hit",
            description: "Valid HTTPS URL but not Zenodo/Figshare",
            authors: [],
            publisher: "PANGAEA",
            publication_year: 2025,
            license: null,
            landing_url: pangaeaLandingUrl,
            bbox: null,
            vertical_datum: null,
            file_count: 0,
            total_size_bytes: null,
            files_loaded: false,
            files: [],
            tags: [],
          },
        ],
        total: 4,
        per_source_status: [],
        warnings: [],
      });
    });

    // Now resolve #1 LATE — must be ignored
    await act(async () => {
      pendingSearches[0].resolve({
        hits: [
          {
            source: "zenodo",
            id: "zenodo-stale",
            doi: "10.5281/zenodo.0000",
            title: "Stale Older Hit",
            description: "Must be discarded",
            authors: [],
            publisher: "Zenodo",
            publication_year: 2020,
            license: null,
            landing_url: null,
            bbox: null,
            vertical_datum: null,
            file_count: 0,
            total_size_bytes: null,
            files_loaded: false,
            files: [],
            tags: [],
          },
        ],
        total: 1,
        per_source_status: [],
        warnings: [],
      });
    });

    assert.ok(view.getByTestId("open-science-hit-zenodo-1001"));
    assert.equal(view.queryByTestId("open-science-hit-zenodo-stale"), null);

    // [P1-4] Safe HTTPS hit has landing button; javascript: and http:// hits do NOT
    const safeCard = view.getByTestId("open-science-hit-zenodo-1001");
    assert.ok(safeCard.querySelector('[data-testid="open-science-landing-zenodo-1001"]'));
    assert.equal(view.queryByTestId("open-science-landing-datacite-unsafe"), null);
    assert.equal(view.queryByTestId("open-science-landing-figshare-http"), null);

    // [P2-3] Non-Zenodo/Figshare DataCite hits with file_count=0 hide Inspect files button
    assert.equal(view.queryByTestId("open-science-files-toggle-datacite-pangaea-https"), null);
    assert.ok(view.getByTestId("open-science-files-toggle-zenodo-1001"));

    // [P2-3] DOI copy button shows openScienceCopiedDoi feedback
    const copyBtn = view.getByTestId("open-science-copy-doi-zenodo-1001");
    await act(async () => {
      fireEvent.click(copyBtn);
    });
    assert.equal(copiedText, "10.5281/zenodo.1001");
    assert.match(copyBtn.textContent ?? "", /已复制|Copied|コピー済み/);

    // [P1-2] Expand -> collapse -> re-expand while loading does NOT trigger duplicate concurrent IPC calls
    const filesToggle = view.getByTestId("open-science-files-toggle-zenodo-1001");
    fireEvent.click(filesToggle); // expand & start IPC
    fireEvent.click(filesToggle); // collapse
    fireEvent.click(filesToggle); // re-expand while still loading
    assert.equal(resolveFilesCalls, 1);

    // Resolve files with 1 safe HTTPS URL and 1 unsafe http:// URL
    await act(async () => {
      resolvePendingFiles?.({
        doi_or_id: "10.5281/zenodo.1001",
        source: "zenodo",
        resolved_repo: "zenodo:1001",
        files: [
          {
            name: "vel.tif",
            size_bytes: 512,
            download_url: safeHttpsFileUrl,
            mime_type: "image/tiff",
          },
          {
            name: "insecure.tif",
            size_bytes: 512,
            download_url: unsafeHttpUrl,
            mime_type: "image/tiff",
          },
        ],
      });
    });

    const filesList = view.getByTestId("open-science-files-list-zenodo-1001");
    const externalBtns = filesList.querySelectorAll('[data-testid^="open-science-file-download-"]');
    const projectDownloadBtns = filesList.querySelectorAll(
      '[data-testid^="open-science-file-project-download-"]'
    );
    assert.equal(externalBtns.length, 1, "only the safe HTTPS file should render an external link button");
    assert.equal(
      projectDownloadBtns.length,
      1,
      "only the safe HTTPS file should render a Download to Project button"
    );

    // [P1-3] Serialized Tauri ShellError plain object renders localized message, never "[object Object]"
    throwShellErrorNext = true;
    await act(async () => {
      fireEvent.click(view.getByTestId("open-science-search-submit-btn"));
    });
    const errText = view.getByTestId("open-science-error-state").textContent ?? "";
    assert.ok(errText.length > 0);
    assert.equal(errText.includes("[object Object]"), false);
  } finally {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: originalClipboard,
    });
  }
});

test("[P1-5][P2-1][P2-2] DataSourceCatalogModal enforces category scoping, radar-band visibility invariant, Open Science focus/persistence, and visible pinned count", async () => {
  // [P2-2] Pre-seed pinned sources with 1 valid ID and 2 stale/unknown IDs
  window.localStorage.setItem(
    PINNED_CATALOG_SOURCES_STORAGE_KEY,
    JSON.stringify(["dem.cop30.v1", "removed.stale.dataset.v1", "deleted.source.v9"])
  );

  // [P2-1] Open directly in open-science mode
  const openScienceView = render(
    <DataSourceCatalogModal
      isOpen
      initialCategory="open-science"
      availableSources={SAMPLE_SOURCES}
      activeResourceId="science.sentinel-1.slc.v1"
      onClose={() => {}}
      onSelectSource={() => {}}
    />
  );

  // Wait for the 50ms focus timer
  await act(async () => {
    await new Promise((r) => setTimeout(r, 80));
  });
  const openScienceInput = openScienceView.getByTestId("open-science-query-input");
  assert.equal(
    document.activeElement,
    openScienceInput,
    "open-science mode should focus open-science-query-input, not top local search input"
  );

  // [P2-1] localStorage must NOT persist "open-science" as sticky default reopen category
  const savedRaw = window.localStorage.getItem("eostage.dataSourceCatalog.lastState.v1");
  if (savedRaw) {
    const parsed = JSON.parse(savedRaw) as { activeCategory?: string };
    assert.notEqual(parsed.activeCategory, "open-science");
  }

  cleanup();

  // [P1-5] & [P2-2] Reopen normally
  const view = render(
    <DataSourceCatalogModal
      isOpen
      availableSources={SAMPLE_SOURCES}
      activeResourceId="science.sentinel-1.slc.v1"
      onClose={() => {}}
      onSelectSource={() => {}}
    />
  );

  // [P2-2] Pinned chip must show 1 (only dem.cop30.v1), NOT 3
  const pinnedChip = view.getByTestId("catalog-pinned-filter-chip");
  assert.match(pinnedChip.textContent ?? "", /\(1\)|（1）|1/);
  assert.equal((pinnedChip.textContent ?? "").includes("3"), false);

  // [P1-5] In primary-dem, applying scientific facets must stay scoped to primary-dem (no SAR leakage)
  fireEvent.click(view.getByTestId("catalog-nav-primary-dem"));
  fireEvent.click(view.getByTestId("catalog-scientific-facets-toggle"));
  fireEvent.click(view.getByTestId("catalog-facet-sensor-sar"));

  // No SAR datasets should leak into primary-dem
  assert.equal(view.queryByTestId("catalog-datum-badge-dem.cop30.v1"), null);
  assert.equal(view.queryByTestId("catalog-datum-badge-dem.nisar-dem.v1"), null);

  // Reset sensor facet, switch to primary-all, verify radar band chips hide when optical or verticalDatum is active
  fireEvent.click(view.getByTestId("catalog-facet-sensor-all"));
  fireEvent.click(view.getByTestId("catalog-nav-primary-all"));
  assert.ok(view.queryByRole("button", { name: "C-Band" }) || view.getByTestId("catalog-scientific-facets-panel"));

  // Selecting optical sensorFamily hides radar band filter
  fireEvent.click(view.getByTestId("catalog-facet-sensor-optical"));
  assert.equal(view.queryByRole("button", { name: "C-Band" }), null);

  // Selecting sar restores radar band filter, then selecting verticalDatum hides it
  fireEvent.click(view.getByTestId("catalog-facet-sensor-sar"));
  fireEvent.click(view.getByTestId("catalog-facet-datum-egm2008"));
  assert.equal(view.queryByRole("button", { name: "C-Band" }), null);
});

test("Visual QC R1 fixes: comparison drawer removes duplicate header close button, federated summary reconciles capped count, and duplicate Zenodo publisher is hidden", async () => {
  window.localStorage.setItem("eostage.locale", "zh-CN");
  const modalView = render(
    <DataSourceCatalogModal
      isOpen
      availableSources={SAMPLE_SOURCES}
      activeResourceId="dem.cop30.v1"
      onClose={() => {}}
      onSelectSource={() => {}}
    />
  );

  // Select 2 DEMs and open comparison drawer
  fireEvent.click(modalView.getByTestId("catalog-nav-primary-dem"));
  fireEvent.click(modalView.getByTestId("catalog-compare-btn-dem.cop30.v1"));
  fireEvent.click(modalView.getByTestId("catalog-compare-btn-dem.nisar-dem.v1"));
  fireEvent.click(modalView.getByTestId("catalog-open-comparison-btn"));

  const drawer = modalView.getByTestId("catalog-comparison-drawer");
  assert.ok(drawer.querySelector('[data-testid="catalog-comparison-back-btn"]'));
  // Only the outer modal header has a close button; drawer header must not render a duplicate close ×
  assert.equal(drawer.querySelector('button[aria-label="关闭"]'), null);
  cleanup();

  // Open Science panel: 20 + 20 + 20 = 60 across sources while merged hits shows 1
  const mockInvoker: OpenScienceInvoker = async (command) => {
    if (command === "open_science_search") {
      const resp: OpenScienceSearchResponse = {
        total: 1,
        warnings: [],
        per_source_status: [
          { source: "datacite", ok: true, hit_count: 20, total_available: 20, elapsed_ms: 20, error: null },
          { source: "zenodo", ok: true, hit_count: 20, total_available: 20, elapsed_ms: 20, error: null },
          { source: "figshare", ok: true, hit_count: 20, total_available: 20, elapsed_ms: 20, error: null },
          { source: "stac_index", ok: true, hit_count: 0, total_available: 0, elapsed_ms: 10, error: null },
        ],
        hits: [
          {
            source: "zenodo",
            id: "z-dup-pub",
            title: "InSAR Velocity Field",
            description: "Interferometric velocity field.",
            authors: ["A. Researcher"],
            publication_year: 2016,
            publisher: "Zenodo",
            license: "cc-by-4.0",
            doi: "10.5281/zenodo.9999",
            landing_url: ["https", "//zenodo.org/records/9999"].join(":"),
            bbox: null,
            vertical_datum: null,
            file_count: 1,
            total_size_bytes: 1024,
            files_loaded: false,
            files: [],
            tags: ["insar"],
          },
        ],
      };
      return resp;
    }
    throw new Error(`unexpected command: ${command}`);
  };

  const panelView = render(
    <DataSourceCatalogModal
      isOpen
      initialCategory="open-science"
      availableSources={SAMPLE_SOURCES}
      activeResourceId="dem.cop30.v1"
      openScienceInvoker={mockInvoker}
      onClose={() => {}}
      onSelectSource={() => {}}
    />
  );

  fireEvent.change(panelView.getByTestId("open-science-query-input"), {
    target: { value: "insar" },
  });
  await act(async () => {
    fireEvent.click(panelView.getByTestId("open-science-search-submit-btn"));
    await new Promise((r) => setTimeout(r, 20));
  });

  const summaryText = panelView.getByTestId("open-science-hits-summary").textContent ?? "";
  assert.ok(summaryText.includes("1") && summaryText.includes("60"), `expected capped summary 1/60, got: ${summaryText}`);

  const cardText = panelView.getByTestId("open-science-hit-z-dup-pub").textContent ?? "";
  assert.equal(cardText.includes("· Zenodo"), false, `duplicate Zenodo publisher should be hidden: ${cardText}`);
  assert.ok(cardText.includes("CC-BY-4.0"), `license should be normalized to uppercase CC-BY-4.0: ${cardText}`);
});

test("Codex P2 fixes: Enter/Space on pin/compare buttons never triggers row selection, and file resolution normalizes namespaced IDs and DataCite repo URLs", async () => {
  let selectedCount = 0;
  let closedCount = 0;
  const view = render(
    <DataSourceCatalogModal
      isOpen
      availableSources={SAMPLE_SOURCES}
      activeResourceId="science.sentinel-1.slc.v1"
      onClose={() => {
        closedCount += 1;
      }}
      onSelectSource={() => {
        selectedCount += 1;
      }}
    />
  );

  fireEvent.click(view.getByTestId("catalog-nav-primary-dem"));
  const pinBtn = view.getByTestId("catalog-pin-btn-dem.cop30.v1");
  const compareBtn = view.getByTestId("catalog-compare-btn-dem.cop30.v1");

  // Pressing Enter or Space while focused on nested pin/compare buttons must NOT bubble into row confirm/select
  fireEvent.keyDown(pinBtn, { key: "Enter", bubbles: true });
  fireEvent.keyDown(pinBtn, { key: " ", bubbles: true });
  fireEvent.keyDown(compareBtn, { key: "Enter", bubbles: true });
  fireEvent.keyDown(compareBtn, { key: " ", bubbles: true });
  assert.equal(selectedCount, 0, "Enter/Space on nested pin/compare buttons must not select row");
  assert.equal(closedCount, 0, "Enter/Space on nested pin/compare buttons must not close modal");
  cleanup();

  // File resolution normalizes namespaced IDs (`figshare:45678`) and DataCite Zenodo landing URLs
  const resolveCalls: Array<{ doi_or_id: string; source?: string }> = [];
  const zenodoUrl = ["https", "//zenodo.org/records/778899"].join(":");
  const mockInvoker: OpenScienceInvoker = async (command, args) => {
    if (command === "open_science_search") {
      const resp: OpenScienceSearchResponse = {
        total: 2,
        warnings: [],
        per_source_status: [
          { source: "figshare", ok: true, hit_count: 1, total_available: 1, elapsed_ms: 10, error: null },
          { source: "datacite", ok: true, hit_count: 1, total_available: 1, elapsed_ms: 10, error: null },
        ],
        hits: [
          {
            source: "figshare",
            id: "figshare:45678",
            title: "Figshare Hit Without DOI",
            description: "No DOI and no landing URL.",
            authors: [],
            publication_year: 2024,
            publisher: "Figshare",
            license: null,
            doi: null,
            landing_url: null,
            bbox: null,
            vertical_datum: null,
            file_count: 1,
            total_size_bytes: null,
            files_loaded: false,
            files: [],
            tags: [],
          },
          {
            source: "datacite",
            id: "datacite:non-zenodo-doi",
            title: "DataCite Hit Resolvable Via Zenodo URL",
            description: "Institutional DOI pointing to Zenodo record.",
            authors: [],
            publication_year: 2025,
            publisher: "Institute",
            license: null,
            doi: "10.9999/inst.1234",
            landing_url: zenodoUrl,
            bbox: null,
            vertical_datum: null,
            file_count: 0,
            total_size_bytes: null,
            files_loaded: false,
            files: [],
            tags: [],
          },
        ],
      };
      return resp;
    }
    if (command === "open_science_resolve_files") {
      const req = ((args as Record<string, unknown>)?.request ?? args) as Record<string, unknown>;
      resolveCalls.push({
        doi_or_id: String(req?.doi_or_id ?? ""),
        source: String(req?.source ?? ""),
      });
      return {
        doi_or_id: String(req?.doi_or_id ?? ""),
        source: "zenodo",
        files: [],
      } as OpenScienceFilesResponse;
    }
    throw new Error(`unexpected command: ${command}`);
  };

  const panelView = render(
    <DataSourceCatalogModal
      isOpen
      initialCategory="open-science"
      availableSources={SAMPLE_SOURCES}
      activeResourceId="dem.cop30.v1"
      openScienceInvoker={mockInvoker}
      onClose={() => {}}
      onSelectSource={() => {}}
    />
  );

  fireEvent.change(panelView.getByTestId("open-science-query-input"), { target: { value: "dem" } });
  await act(async () => {
    fireEvent.click(panelView.getByTestId("open-science-search-submit-btn"));
    await new Promise((r) => setTimeout(r, 20));
  });

  await act(async () => {
    fireEvent.click(panelView.getByTestId("open-science-files-toggle-figshare:45678"));
    fireEvent.click(panelView.getByTestId("open-science-files-toggle-datacite:non-zenodo-doi"));
    await new Promise((r) => setTimeout(r, 20));
  });

  assert.equal(resolveCalls.length, 2);
  assert.equal(resolveCalls[0].doi_or_id, "45678", "figshare:45678 must strip namespaced prefix");
  assert.equal(resolveCalls[1].doi_or_id, zenodoUrl, "DataCite hit resolvable via Zenodo URL must pass landing URL");
});

test("DataSourceCatalogModal keeps left sidebar pure navigation and places inline filters in center column", () => {
  const view = render(
    <DataSourceCatalogModal
      isOpen
      initialCategory="primary-sar"
      availableSources={SAMPLE_SOURCES}
      activeResourceId="science.sentinel-1.slc.v1"
      onClose={() => {}}
      onSelectSource={() => {}}
    />
  );

  // Left sidebar must remain pure category navigation (no band or scientific facet filters)
  const sidebarNav = view.getByTestId("catalog-sidebar-nav");
  assert.equal(sidebarNav.querySelector('[data-testid="catalog-scientific-facets-toggle"]'), null);
  assert.equal(sidebarNav.querySelector('[data-testid="catalog-band-filter-group"]'), null);
  assert.equal(sidebarNav.querySelector('[data-testid="catalog-scientific-facets-panel"]'), null);

  // Filters live in the center inline filter bar
  const inlineFilterBar = view.getByTestId("catalog-inline-filter-bar");
  assert.ok(inlineFilterBar.querySelector('[data-testid="catalog-band-filter-group"]'));
  assert.ok(inlineFilterBar.querySelector('[data-testid="catalog-scientific-facets-toggle"]'));

  // Expanding scientific facets keeps the panel out of the left sidebar
  fireEvent.click(view.getByTestId("catalog-scientific-facets-toggle"));
  assert.ok(view.getByTestId("catalog-scientific-facets-panel"));
  assert.equal(sidebarNav.querySelector('[data-testid="catalog-scientific-facets-panel"]'), null);

  // Opening DatasetComparisonDrawer hides the center inline filter bar cleanly
  fireEvent.click(view.getByTestId("catalog-nav-primary-dem"));
  fireEvent.click(view.getByTestId("catalog-compare-btn-dem.cop30.v1"));
  fireEvent.click(view.getByTestId("catalog-compare-btn-dem.nisar-dem.v1"));
  fireEvent.click(view.getByTestId("catalog-open-comparison-btn"));

  assert.ok(view.getByTestId("catalog-comparison-drawer"));
  assert.equal(view.queryByTestId("catalog-inline-filter-bar"), null);
  assert.equal(view.queryByTestId("catalog-scientific-facets-toggle"), null);
  assert.equal(view.queryByTestId("catalog-scientific-facets-panel"), null);
  assert.equal(sidebarNav.querySelector('[data-testid="catalog-scientific-facets-toggle"]'), null);
  assert.equal(sidebarNav.querySelector('[data-testid="catalog-band-filter-group"]'), null);
});

test("OpenScienceDiscoveryPanel 1-click Download to Project shows spinner, SHA-256 verified badge, open-folder action, and inline error on failure", async () => {
  const safeFileUrl = ["https", "//zenodo.org/records/5555/files/velocity.tif"].join(":");
  const downloadCalls: Array<Record<string, unknown>> = [];
  let failDownload = false;

  const mockInvoker: OpenScienceInvoker = async <T,>(
    command: string,
    args?: Record<string, unknown>
  ): Promise<T> => {
    if (command === "open_science_search") {
      return {
        total: 1,
        warnings: [],
        per_source_status: [
          { source: "zenodo", ok: true, hit_count: 1, total_available: 1, elapsed_ms: 15, error: null },
        ],
        hits: [
          {
            source: "zenodo",
            id: "zenodo-5555",
            doi: "10.5281/zenodo.5555",
            title: "Tibetan Plateau Velocity Archive",
            description: "Published LOS velocity field.",
            authors: ["C. Scientist"],
            publication_year: 2026,
            publisher: "Zenodo",
            license: "CC-BY-4.0",
            landing_url: null,
            bbox: null,
            vertical_datum: null,
            file_count: 1,
            total_size_bytes: 2048,
            files_loaded: true,
            files: [
              {
                name: "velocity.tif",
                download_url: safeFileUrl,
                size_bytes: 2048,
                checksum: "sha256:" + "a".repeat(64),
                media_type: "image/tiff",
              },
            ],
            keywords: [],
          },
        ],
      } as T;
    }
    if (command === "open_science_download_file_to_workspace") {
      downloadCalls.push((args?.request as Record<string, unknown>) ?? {});
      if (failDownload) {
        failDownload = false;
        throw {
          code: "OPEN_SCIENCE_CHECKSUM_MISMATCH",
          message_key: "open_science.invalid_request",
          context: "SHA-256 mismatch on velocity.tif",
        };
      }
      return {
        workspace_id: "ws-active",
        saved_path: "/workspace/downloads/open_science/velocity.tif",
        relative_path: "downloads/open_science/velocity.tif",
        filename: "velocity.tif",
        bytes_written: 2048,
        checksum_status: "verified_sha256",
        computed_sha256: "a".repeat(64),
        computed_md5: null,
        expected_checksum: "sha256:" + "a".repeat(64),
      } as T;
    }
    throw new Error(`unexpected command: ${command}`);
  };

  const view = render(
    <DataSourceCatalogModal
      isOpen
      initialCategory="open-science"
      availableSources={SAMPLE_SOURCES}
      activeResourceId="science.sentinel-1.slc.v1"
      openScienceInvoker={mockInvoker}
      onClose={() => {}}
      onSelectSource={() => {}}
    />
  );

  fireEvent.change(view.getByTestId("open-science-query-input"), {
    target: { value: "tibetan velocity" },
  });
  await act(async () => {
    fireEvent.click(view.getByTestId("open-science-search-submit-btn"));
  });

  fireEvent.click(view.getByTestId("open-science-files-toggle-zenodo-5555"));
  const dlBtn = view.getByTestId("open-science-file-project-download-zenodo-5555-0");
  await act(async () => {
    fireEvent.click(dlBtn);
  });

  assert.equal(downloadCalls.length, 1);
  assert.equal(downloadCalls[0]?.filename, "velocity.tif");
  assert.equal(downloadCalls[0]?.download_url, safeFileUrl);
  assert.equal(downloadCalls[0]?.checksum, "sha256:" + "a".repeat(64));

  const savedBanner = view.getByTestId("open-science-file-saved-zenodo-5555-0");
  assert.match(savedBanner.textContent ?? "", /downloads\/open_science\/velocity\.tif/);
  const checksumPill = view.getByTestId("open-science-file-checksum-pill-zenodo-5555-0");
  assert.match(checksumPill.textContent ?? "", /SHA-256/);
  assert.ok(view.getByTestId("open-science-file-open-folder-zenodo-5555-0"));

  // Re-download failure surfaces clear inline error without crashing
  failDownload = true;
  await act(async () => {
    fireEvent.click(dlBtn);
  });
  const errEl = view.getByTestId("open-science-file-download-error-zenodo-5555-0");
  assert.match(errEl.textContent ?? "", /SHA-256 mismatch|OPEN_SCIENCE_CHECKSUM_MISMATCH/);
});

test("OpenScienceDiscoveryPanel Phase 2 supports CKAN/OWID/ArcGIS/Curated pills, format chips, OWID CSV+sidecar save, and MapLibre vector_top overlay with truncation badge", async () => {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = [];
  const registeredLayerIds: string[] = [];

  const mockSearchRes: OpenScienceSearchResponse = {
    total: 3,
    warnings: [],
    per_source_status: [
      { source: "ckan", ok: true, hit_count: 1, total_available: 1, elapsed_ms: 12, error: null },
      { source: "owid", ok: true, hit_count: 1, total_available: 1, elapsed_ms: 18, error: null },
      { source: "arcgis_feature", ok: true, hit_count: 1, total_available: 1, elapsed_ms: 5, error: null },
      { source: "curated_picks", ok: true, hit_count: 0, total_available: 0, elapsed_ms: 1, error: null },
    ],
    hits: [
      {
        id: "ckan:data_gov_us:pkg-1",
        doi: null,
        title: "US Coastal Elevation GeoJSON",
        description: "Data.gov spatial elevation contours.",
        authors: [],
        publisher: "NOAA",
        publication_year: 2025,
        license: "CC0-1.0",
        source: "ckan",
        landing_url: "https://catalog.data.gov/dataset/coastal-elevation",
        bbox: [-122.5, 37.5, -122.0, 38.0],
        keywords: ["elevation", "geojson"],
        vertical_datum: null,
        file_count: 1,
        total_size_bytes: 4096,
        files_loaded: true,
        files: [
          {
            name: "contours.geojson",
            download_url: "https://catalog.data.gov/files/contours.geojson",
            size_bytes: 4096,
            checksum: null,
            media_type: "application/geo+json",
          },
        ],
        portal_id: "data_gov_us",
        overlap_ratio: 0.72,
      },
      {
        id: "owid:annual-co2-emissions",
        doi: null,
        title: "Annual CO2 Emissions",
        description: "Global CO2 emissions time series.",
        authors: ["Our World in Data"],
        publisher: "Our World in Data (OWID)",
        publication_year: 2025,
        license: "CC-BY-4.0",
        source: "owid",
        landing_url: "https://ourworldindata.org/grapher/annual-co2-emissions",
        bbox: null,
        keywords: ["owid", "csv"],
        vertical_datum: null,
        file_count: 2,
        total_size_bytes: null,
        files_loaded: true,
        files: [],
        portal_id: "owid",
        citation_text: "Global Carbon Project (2025)",
        units: ["tonnes"],
      },
      {
        id: "arcgis:ntad_bridges",
        doi: null,
        title: "NTAD National Bridge Inventory (NBI)",
        description: "Linear infrastructure bridges vector layer.",
        authors: [],
        publisher: "U.S. Department of Transportation - BTS (bts.gov)",
        publication_year: null,
        license: "US Public Domain (DOT/BTS)",
        source: "arcgis_feature",
        landing_url: "https://services.arcgis.com/example/FeatureServer/0",
        bbox: [-180.0, 18.0, -64.0, 72.0],
        keywords: ["arcgis", "ntad", "geojson"],
        vertical_datum: null,
        file_count: null,
        total_size_bytes: null,
        files_loaded: false,
        files: [],
        portal_id: "ntad_bridges",
      },
    ],
  };

  const mockOwidSaved: OwidMaterializedResult = {
    workspace_id: "ws-active",
    slug: "annual-co2-emissions",
    title: "Annual CO2 Emissions",
    citation: "Global Carbon Project (2025)",
    units: ["tonnes"],
    csv_saved_path: "/ws/downloads/open_science/owid/annual-co2-emissions.csv",
    csv_relative_path: "downloads/open_science/owid/annual-co2-emissions.csv",
    meta_saved_path: "/ws/downloads/open_science/owid/annual-co2-emissions.meta.json",
    meta_relative_path: "downloads/open_science/owid/annual-co2-emissions.meta.json",
    csv_bytes_written: 1024,
    csv_sha256: "c".repeat(64),
    meta_bytes_written: 512,
    retrieved_at_utc: "2026-01-15T00:00:00Z",
  };

  const mockArcgisRes: ArcgisLayerQueryResult = {
    layer_id: "ntad_bridges",
    portal_id: "bts_ntad",
    display_name: "NTAD National Bridge Inventory (NBI)",
    publisher: "U.S. Department of Transportation - BTS (bts.gov)",
    geometry_type: "Point",
    feature_collection: {
      type: "FeatureCollection",
      features: [
        {
          type: "Feature",
          id: 1,
          geometry: { type: "Point", coordinates: [-122.25, 37.8] },
          properties: { OBJECTID: 1, FACILITY_CARRIED_007: "BAY BRIDGE" },
        },
      ],
    },
    feature_count: 5000,
    vertex_count: 5000,
    pages_fetched: 5,
    bytes_fetched: 120000,
    truncated: true,
    truncation_reason: "truncated_result: reached feature limit (5000 features)",
    default_style: { color: "#f59e0b", radius: 4 },
    workspace_relative_path: "downloads/open_science/arcgis/ntad_bridges_123456abcdef.geojson",
  };

  const mockInvoker: OpenScienceInvoker = async <T,>(
    command: string,
    args?: Record<string, unknown>,
  ): Promise<T> => {
    calls.push({ command, args });
    if (command === "open_science_search") return mockSearchRes as T;
    if (command === "open_science_download_owid_to_workspace") return mockOwidSaved as T;
    if (command === "open_science_query_arcgis_layer") return mockArcgisRes as T;
    throw new Error(`unexpected command: ${command}`);
  };

  try {
    const view = render(
      <DataSourceCatalogModal
        isOpen
        initialCategory="open-science"
        availableSources={SAMPLE_SOURCES}
        activeResourceId="science.sentinel-1.slc.v1"
        workingBbox={{ west: -122.5, south: 37.5, east: -122.0, north: 38.0 }}
        openScienceInvoker={mockInvoker}
        onClose={() => {}}
        onSelectSource={() => {}}
      />,
    );

    // Phase 2 source pills are present and toggleable
    fireEvent.click(view.getByTestId("open-science-source-chip-ckan"));
    fireEvent.click(view.getByTestId("open-science-source-chip-owid"));
    fireEvent.click(view.getByTestId("open-science-source-chip-arcgis_feature"));
    assert.ok(view.getByTestId("open-science-source-chip-curated_picks"));

    // Select GEOJSON + CSV resource format filter chips
    fireEvent.click(view.getByTestId("open-science-format-chip-GEOJSON"));
    fireEvent.click(view.getByTestId("open-science-format-chip-CSV"));

    fireEvent.change(view.getByTestId("open-science-query-input"), {
      target: { value: "infrastructure" },
    });
    await act(async () => {
      fireEvent.click(view.getByTestId("open-science-search-submit-btn"));
    });

    const searchCall = calls.find((c) => c.command === "open_science_search");
    assert.ok(searchCall);
    const req = (searchCall.args as { request: Record<string, unknown> }).request;
    assert.deepEqual(req.resource_formats, ["GEOJSON", "CSV"]);
    assert.ok((req.sources as string[]).includes("ckan"));
    assert.ok((req.sources as string[]).includes("owid"));
    assert.ok((req.sources as string[]).includes("arcgis_feature"));
    assert.ok((req.sources as string[]).includes("curated_picks"));

    // CKAN, OWID, and ArcGIS cards render cleanly
    assert.ok(view.getByTestId("open-science-hit-ckan:data_gov_us:pkg-1"));
    const owidCard = view.getByTestId("open-science-hit-owid:annual-co2-emissions");
    assert.match(owidCard.textContent ?? "", /Global Carbon Project/);
    assert.match(owidCard.textContent ?? "", /tonnes/);

    // Materialize OWID CSV + Citation sidecar
    await act(async () => {
      fireEvent.click(view.getByTestId("open-science-owid-materialize-owid:annual-co2-emissions"));
    });
    const owidCall = calls.find((c) => c.command === "open_science_download_owid_to_workspace");
    assert.ok(owidCall);
    assert.equal(owidCall.args?.slug, "annual-co2-emissions");
    const owidSavedEl = view.getByTestId("open-science-owid-saved-owid:annual-co2-emissions");
    assert.match(
      owidSavedEl.textContent ?? "",
      /downloads\/open_science\/owid\/annual-co2-emissions\.csv/,
    );
    assert.match(
      owidSavedEl.textContent ?? "",
      /downloads\/open_science\/owid\/annual-co2-emissions\.meta\.json/,
    );

    // Overlay ArcGIS NTAD layer onto MapLibre with anchorSlot: "vector_top"
    await act(async () => {
      fireEvent.click(view.getByTestId("open-science-arcgis-overlay-arcgis:ntad_bridges"));
    });
    const arcgisCall = calls.find((c) => c.command === "open_science_query_arcgis_layer");
    assert.ok(arcgisCall);
    const arcgisReq = (arcgisCall.args as { request: Record<string, unknown> }).request;
    assert.equal(arcgisReq.layer_id, "ntad_bridges");
    assert.deepEqual(arcgisReq.bbox, [-122.5, 37.5, -122.0, 38.0]);
    assert.equal(arcgisReq.save_to_workspace, true);

    // Truncation badge renders cleanly
    const truncBadge = view.getByTestId("open-science-arcgis-truncated-arcgis:ntad_bridges");
    assert.ok(truncBadge);

    // Verify unifiedMapLayerStore registered the layer with origin: open_science and vector_top anchor
    const ws = unifiedMapLayerStore.getWorkspaceSnapshot("manual");
    const overlaid = ws.orderedLayerIds
      .map((id) => ws.layersById[id])
      .find((l) => l?.id.startsWith("os-arcgis:ntad_bridges:"));
    assert.ok(overlaid, "expected ArcGIS NTAD layer registered in unifiedMapLayerStore");
    registeredLayerIds.push(overlaid.id);
    assert.equal(overlaid.origin, "open_science");
    assert.equal(overlaid.renderKind, "geojson_vector");
    assert.equal(overlaid.zSlot, UNIFIED_ANCHOR_VECTOR_TOP);
    assert.equal(overlaid.style.strokeColor, "#f59e0b");
    assert.equal(overlaid.metadata?.truncated, true);
  } finally {
    for (const id of registeredLayerIds) {
      unifiedMapLayerStore.removeLayer("manual", id);
    }
  }
});

test("DataSourceCatalogModal forwards isolated Agent AOI and agent:<sessionId> mapWorkspaceId to OpenScienceDiscoveryPanel", async () => {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = [];
  const agentWorkspaceId = "agent:sess-isolated-9" as const;
  const registeredLayerIds: string[] = [];

  const mockInvoker: OpenScienceInvoker = async <T,>(
    command: string,
    args?: Record<string, unknown>,
  ): Promise<T> => {
    calls.push({ command, args });
    if (command === "open_science_search") {
      return {
        total: 1,
        warnings: [],
        per_source_status: [
          {
            source: "arcgis_feature",
            ok: true,
            hit_count: 1,
            total_available: 1,
            elapsed_ms: 4,
            error: null,
          },
        ],
        hits: [
          {
            id: "arcgis:ntad_railways",
            doi: null,
            title: "NTAD North American Rail Network Lines",
            description: "Linear infrastructure railways vector layer.",
            authors: [],
            publisher: "BTS",
            publication_year: null,
            license: "US Public Domain (DOT/BTS)",
            source: "arcgis_feature",
            landing_url: "https://services.arcgis.com/example/FeatureServer/0",
            bbox: [-180.0, 18.0, -64.0, 72.0],
            keywords: ["arcgis", "ntad", "geojson"],
            vertical_datum: null,
            file_count: null,
            total_size_bytes: null,
            files_loaded: false,
            files: [],
            portal_id: "ntad_railways",
          },
        ],
      } as T;
    }
    if (command === "open_science_query_arcgis_layer") {
      return {
        layer_id: "ntad_railways",
        portal_id: "bts_ntad",
        display_name: "NTAD North American Rail Network Lines",
        publisher: "BTS",
        geometry_type: "LineString",
        feature_collection: {
          type: "FeatureCollection",
          features: [
            {
              type: "Feature",
              id: 7,
              geometry: {
                type: "LineString",
                coordinates: [
                  [-118.4, 34.0],
                  [-118.2, 34.1],
                ],
              },
              properties: { OBJECTID: 7 },
            },
          ],
        },
        feature_count: 1,
        vertex_count: 2,
        pages_fetched: 1,
        bytes_fetched: 512,
        truncated: false,
        truncation_reason: null,
        default_style: { color: "#ef4444", width: 2 },
        workspace_relative_path: "downloads/open_science/arcgis/ntad_railways_999999abcdef.geojson",
      } as T;
    }
    throw new Error(`unexpected command: ${command}`);
  };

  try {
    const view = render(
      <DataSourceCatalogModal
        isOpen
        initialCategory="open-science"
        availableSources={SAMPLE_SOURCES}
        activeResourceId="science.sentinel-1.slc.v1"
        workingBbox={{ west: -118.5, south: 33.9, east: -118.1, north: 34.2 }}
        mapWorkspaceId={agentWorkspaceId}
        openScienceInvoker={mockInvoker}
        onClose={() => {}}
        onSelectSource={() => {}}
      />,
    );

    fireEvent.click(view.getByTestId("open-science-source-chip-arcgis_feature"));
    fireEvent.change(view.getByTestId("open-science-query-input"), {
      target: { value: "railways" },
    });
    await act(async () => {
      fireEvent.click(view.getByTestId("open-science-search-submit-btn"));
    });
    await act(async () => {
      fireEvent.click(view.getByTestId("open-science-arcgis-overlay-arcgis:ntad_railways"));
    });

    const arcgisCall = calls.find((c) => c.command === "open_science_query_arcgis_layer");
    assert.ok(arcgisCall);
    const arcgisReq = (arcgisCall.args as { request: Record<string, unknown> }).request;
    assert.deepEqual(arcgisReq.bbox, [-118.5, 33.9, -118.1, 34.2]);

    const agentWs = unifiedMapLayerStore.getWorkspaceSnapshot(agentWorkspaceId);
    const manualWs = unifiedMapLayerStore.getWorkspaceSnapshot("manual");
    const overlaid = agentWs.orderedLayerIds
      .map((id) => agentWs.layersById[id])
      .find((l) => l?.id.startsWith("os-arcgis:ntad_railways:"));
    assert.ok(overlaid, "expected layer registered in isolated agent:<sessionId> map workspace");
    registeredLayerIds.push(overlaid.id);
    assert.equal(overlaid.origin, "open_science");
    assert.equal(overlaid.zSlot, UNIFIED_ANCHOR_VECTOR_TOP);
    assert.equal(
      manualWs.orderedLayerIds.some((id) => id.startsWith("os-arcgis:ntad_railways:")),
      false,
      "manual map workspace must remain untouched when opened from an isolated Agent session",
    );
  } finally {
    for (const id of registeredLayerIds) {
      unifiedMapLayerStore.removeLayer(agentWorkspaceId, id);
    }
  }
});

test("DataSourceCatalogModal forwards bound project workspaceId to ArcGIS overlay, OWID materialization, and file download IPC calls", async () => {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = [];
  const agentMapWorkspaceId = "agent:sess-project-b" as const;
  const boundProjectWorkspaceId = "ws-project-b";
  const registeredLayerIds: string[] = [];

  const mockInvoker: OpenScienceInvoker = async <T,>(
    command: string,
    args?: Record<string, unknown>,
  ): Promise<T> => {
    calls.push({ command, args });
    if (command === "open_science_search") {
      return {
        total: 3,
        warnings: [],
        per_source_status: [
          { source: "arcgis_feature", ok: true, hit_count: 1, total_available: 1, elapsed_ms: 4, error: null },
          { source: "owid", ok: true, hit_count: 1, total_available: 1, elapsed_ms: 6, error: null },
          { source: "zenodo", ok: true, hit_count: 1, total_available: 1, elapsed_ms: 8, error: null },
        ],
        hits: [
          {
            id: "arcgis:ntad_bridges",
            doi: null,
            title: "NTAD Bridges Project B",
            description: "Bridge inventory for project B.",
            authors: [],
            publisher: "BTS",
            publication_year: null,
            license: "US Public Domain (DOT/BTS)",
            source: "arcgis_feature",
            landing_url: "https://services.arcgis.com/example/FeatureServer/0",
            bbox: [-118.5, 33.9, -118.1, 34.2],
            keywords: ["arcgis", "ntad"],
            vertical_datum: null,
            file_count: null,
            total_size_bytes: null,
            files_loaded: false,
            files: [],
            portal_id: "ntad_bridges",
          },
          {
            id: "owid:annual-co2-emissions",
            doi: null,
            title: "Annual CO2 Emissions Project B",
            description: "Global CO2 emissions time series.",
            authors: ["Our World in Data"],
            publisher: "Our World in Data (OWID)",
            publication_year: 2025,
            license: "CC-BY-4.0",
            source: "owid",
            landing_url: "https://ourworldindata.org/grapher/annual-co2-emissions",
            bbox: null,
            keywords: ["owid", "csv"],
            vertical_datum: null,
            file_count: 2,
            total_size_bytes: null,
            files_loaded: true,
            files: [],
            portal_id: "owid",
          },
          {
            id: "zenodo:8888",
            doi: "10.5281/zenodo.8888",
            title: "Project B Subsidence Raster",
            description: "Project B GeoTIFF sample.",
            authors: ["Author"],
            publisher: "Zenodo",
            publication_year: 2025,
            license: "CC-BY-4.0",
            source: "zenodo",
            landing_url: "https://zenodo.org/records/8888",
            bbox: [-118.5, 33.9, -118.1, 34.2],
            keywords: ["insar"],
            vertical_datum: null,
            file_count: 1,
            total_size_bytes: 1024,
            files_loaded: true,
            files: [
              {
                name: "subsidence_b.tif",
                download_url: "https://zenodo.org/api/records/8888/files/subsidence_b.tif/content",
                size_bytes: 1024,
                checksum: "sha256:" + "b".repeat(64),
                media_type: "image/tiff",
              },
            ],
          },
        ],
      } as T;
    }
    if (command === "open_science_query_arcgis_layer") {
      return {
        layer_id: "ntad_bridges",
        portal_id: "bts_ntad",
        display_name: "NTAD Bridges Project B",
        publisher: "BTS",
        geometry_type: "Point",
        feature_collection: {
          type: "FeatureCollection",
          features: [
            {
              type: "Feature",
              id: 1,
              geometry: { type: "Point", coordinates: [-118.3, 34.05] },
              properties: { OBJECTID: 1 },
            },
          ],
        },
        feature_count: 1,
        vertex_count: 1,
        pages_fetched: 1,
        bytes_fetched: 256,
        truncated: false,
        truncation_reason: null,
        default_style: { color: "#f59e0b", radius: 4 },
        workspace_relative_path: "downloads/open_science/arcgis/ntad_bridges_projb.geojson",
      } as T;
    }
    if (command === "open_science_download_owid_to_workspace") {
      return {
        workspace_id: boundProjectWorkspaceId,
        slug: "annual-co2-emissions",
        title: "Annual CO2 Emissions Project B",
        citation: "Global Carbon Project (2025)",
        units: ["tonnes"],
        csv_saved_path: "/ws-b/downloads/open_science/owid/annual-co2-emissions.csv",
        csv_relative_path: "downloads/open_science/owid/annual-co2-emissions.csv",
        meta_saved_path: "/ws-b/downloads/open_science/owid/annual-co2-emissions.meta.json",
        meta_relative_path: "downloads/open_science/owid/annual-co2-emissions.meta.json",
        csv_bytes_written: 1024,
        csv_sha256: "d".repeat(64),
        meta_bytes_written: 512,
        retrieved_at_utc: "2026-01-15T00:00:00Z",
      } as T;
    }
    if (command === "open_science_download_file_to_workspace") {
      return {
        workspace_id: boundProjectWorkspaceId,
        saved_path: "/ws-b/downloads/open_science/subsidence_b.tif",
        relative_path: "downloads/open_science/subsidence_b.tif",
        filename: "subsidence_b.tif",
        bytes_written: 1024,
        checksum_status: "verified_sha256",
        computed_sha256: "b".repeat(64),
        computed_md5: null,
        expected_checksum: "sha256:" + "b".repeat(64),
      } as T;
    }
    throw new Error(`unexpected command: ${command}`);
  };

  try {
    const view = render(
      <DataSourceCatalogModal
        isOpen
        initialCategory="open-science"
        availableSources={SAMPLE_SOURCES}
        activeResourceId="science.sentinel-1.slc.v1"
        workingBbox={{ west: -118.5, south: 33.9, east: -118.1, north: 34.2 }}
        mapWorkspaceId={agentMapWorkspaceId}
        workspaceId={boundProjectWorkspaceId}
        openScienceInvoker={mockInvoker}
        onClose={() => {}}
        onSelectSource={() => {}}
      />,
    );

    fireEvent.click(view.getByTestId("open-science-source-chip-arcgis_feature"));
    fireEvent.click(view.getByTestId("open-science-source-chip-owid"));
    fireEvent.change(view.getByTestId("open-science-query-input"), {
      target: { value: "project b" },
    });
    await act(async () => {
      fireEvent.click(view.getByTestId("open-science-search-submit-btn"));
    });

    await act(async () => {
      fireEvent.click(view.getByTestId("open-science-arcgis-overlay-arcgis:ntad_bridges"));
    });
    await act(async () => {
      fireEvent.click(view.getByTestId("open-science-owid-materialize-owid:annual-co2-emissions"));
    });
    fireEvent.click(view.getByTestId("open-science-files-toggle-zenodo:8888"));
    await act(async () => {
      fireEvent.click(view.getByTestId("open-science-file-project-download-zenodo:8888-0"));
    });

    const arcgisCall = calls.find((c) => c.command === "open_science_query_arcgis_layer");
    assert.ok(arcgisCall);
    assert.equal(
      (arcgisCall.args as { request: Record<string, unknown> }).request.workspace_id,
      boundProjectWorkspaceId,
    );

    const owidCall = calls.find((c) => c.command === "open_science_download_owid_to_workspace");
    assert.ok(owidCall);
    assert.equal(
      (owidCall.args as Record<string, unknown>).workspaceId,
      boundProjectWorkspaceId,
    );

    const fileCall = calls.find((c) => c.command === "open_science_download_file_to_workspace");
    assert.ok(fileCall);
    assert.equal(
      (fileCall.args as { request: Record<string, unknown> }).request.workspace_id,
      boundProjectWorkspaceId,
    );

    const agentWs = unifiedMapLayerStore.getWorkspaceSnapshot(agentMapWorkspaceId);
    const overlaid = agentWs.orderedLayerIds
      .map((id) => agentWs.layersById[id])
      .find((l) => l?.id.startsWith("os-arcgis:ntad_bridges:"));
    assert.ok(overlaid, "expected ArcGIS overlay registered under agent:<sessionId> map workspace");
    registeredLayerIds.push(overlaid.id);
  } finally {
    for (const id of registeredLayerIds) {
      unifiedMapLayerStore.removeLayer(agentMapWorkspaceId, id);
    }
  }
});
