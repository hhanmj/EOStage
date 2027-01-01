import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY } from "../../i18n";
import { MESSAGES } from "../../i18n/locales";
import {
  COMMUNITY_MIRROR_PROVENANCE,
  EGMS_ATTRIBUTION,
  OFFICIAL_EGMS_PROVENANCE,
  setEgmsInvokerForTest,
  type EgmsSearchTilesRequest,
} from "../../lib/egmsBridge";
import { createUnifiedMapLayerStore } from "../../lib/mapLayers/unifiedMapLayerStore";
import { UNIFIED_ANCHOR_DECK_TOP, type UnifiedMapLayer } from "../../lib/mapLayers/unifiedTypes";
import { EgmsCatalogPanel } from "./EgmsCatalogPanel";
import { DataSourceCatalogModal } from "../desktop/DataSourceCatalogModal";

afterEach(() => {
  cleanup();
  setEgmsInvokerForTest(null);
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
});

describe("EgmsCatalogPanel", () => {
  it("separates mapWorkspaceId from downloadWorkspaceId, keeps official vs mirror provenance distinct, and disables swipe for deck overlays", async () => {
    const searchRequests: EgmsSearchTilesRequest[] = [];
    const downloadCalls: Record<string, unknown>[] = [];
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    const addedLayers: Array<UnifiedMapLayer | undefined> = [];
    let swipedTileId: string | null = null;

    setEgmsInvokerForTest(async <T,>(command: string, args?: Record<string, unknown>) => {
      if (command === "egms_search_tiles") {
        const req = args?.request as EgmsSearchTilesRequest;
        searchRequests.push(req);
        return {
          ok: true,
          credential_status: "set",
          query_ids: ["qid-1"],
          tile_count: 1,
          tiles: [
            {
              id: "tile-e40n20",
              level: req.level ?? "L3",
              release: req.release ?? "2020-2025",
              direction: "Ascending",
              swath: "IW2",
              ortho_component: req.level === "L3" ? req.ortho_component ?? "U" : null,
              relative_orbit: 117,
              filename: "EGMS_L3_E40N20_100km_U_2020_2025_1.zip",
              query_id: "qid-1",
              download_url: null,
              bbox: [11.0, 43.0, 11.5, 43.5],
              intersects_aoi: true,
              overlap_ratio: 0.84,
              provenance: OFFICIAL_EGMS_PROVENANCE,
            },
          ],
          remote_bboxes_queried: [[11.0, 43.0, 11.5, 43.5]],
          filtered_out_count: 2,
          release: req.release ?? "2020-2025",
          provenance: OFFICIAL_EGMS_PROVENANCE,
          attribution: EGMS_ATTRIBUTION,
          community_preview_hints: req.include_community_preview
            ? [
                {
                  provenance: COMMUNITY_MIRROR_PROVENANCE,
                  attribution: EGMS_ATTRIBUTION,
                  release: "2019-2023",
                  level: "L2a",
                  country_code: "IT",
                  pmtiles_hint_url: "https://data.source.coop/example.pmtiles",
                  notice: "Zero-auth preview mirror",
                },
              ]
            : [],
        } as T;
      }
      if (command === "egms_download_tile") {
        downloadCalls.push((args?.request ?? {}) as Record<string, unknown>);
        return {
          workspace_id: "ws-active-from-rust",
          saved_path: "/workspace/downloads/egms/EGMS_L3_E40N20_100km_U_2020_2025_1.zip",
          relative_path: "downloads/egms/EGMS_L3_E40N20_100km_U_2020_2025_1.zip",
          sidecar_path: "/workspace/downloads/egms/EGMS_L3_E40N20_100km_U_2020_2025_1.zip.meta.json",
          sidecar_relative_path: "downloads/egms/EGMS_L3_E40N20_100km_U_2020_2025_1.zip.meta.json",
          filename: "EGMS_L3_E40N20_100km_U_2020_2025_1.zip",
          bytes_written: 1024,
          sha256: "deadbeef",
          zip_entries: 1,
          zip_uncompressed_bytes: 2048,
          provenance: OFFICIAL_EGMS_PROVENANCE,
          attribution: EGMS_ATTRIBUTION,
          retrieved_at_utc: "2026-12-31T00:00:00Z",
        } as T;
      }
      throw new Error(`unexpected ${command}`);
    });

    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider>
        <EgmsCatalogPanel
          store={store}
          mapWorkspaceId="manual"
          defaultBbox={[11.0, 43.0, 11.5, 43.5]}
          onAddToMap={(_tile, layer) => addedLayers.push(layer)}
          onSwipeCompare={(tile) => {
            swipedTileId = tile.id;
          }}
          resolveTileDataset={(tile) => ({
            kind: "grid",
            id: tile.id,
            level: "L3",
            release: tile.release,
            orthoComponent: tile.ortho_component ?? "U",
            sourceMode: "official",
            cells: [
              { cellId: "c1", lon: 11.1, lat: 43.1, meanVelocityMmYr: 0.0, temporalCoherence: 0.9 },
              { cellId: "c2", lon: 11.2, lat: 43.2, meanVelocityMmYr: -7.5, temporalCoherence: 0.8 },
            ],
          })}
        />
      </I18nProvider>,
    );

    assert.ok(view.getByTestId("egms-attribution-footer").textContent?.includes(EGMS_ATTRIBUTION));
    const provBadge = view.getByTestId("egms-provenance-badge");
    assert.ok(provBadge.textContent?.includes("Official Copernicus"));
    assert.equal(provBadge.className.includes("bg-sp-accent-strong"), false);
    assert.ok(view.getByTestId("egms-idle-guidance"));

    fireEvent.click(view.getByTestId("egms-ortho-E"));
    const releaseCombo = view.getByTestId("egms-release-select");
    fireEvent.click(releaseCombo);
    fireEvent.click(view.getByRole("option", { name: "2019-2023" }));
    assert.ok(view.getByTestId("egms-archived-release-notice"));

    fireEvent.click(view.getByTestId("egms-mirror-toggle"));
    assert.ok(
      view.getByTestId("egms-provenance-badge").textContent?.includes(COMMUNITY_MIRROR_PROVENANCE),
    );
    fireEvent.change(view.getByTestId("egms-country-code-input"), { target: { value: "it" } });

    fireEvent.click(view.getByTestId("egms-search-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("egms-tile-row-tile-e40n20"));
    });

    // Official tiles stay labeled Official even when mirror hints are also displayed!
    assert.equal(
      view.getByTestId("egms-result-provenance").textContent?.trim(),
      OFFICIAL_EGMS_PROVENANCE,
    );
    assert.ok(view.getByTestId("egms-mirror-hints"));
    assert.equal(searchRequests[0].level, "L3");
    assert.equal(searchRequests[0].ortho_component, "E");
    assert.equal(searchRequests[0].release, "2019-2023");
    assert.equal(searchRequests[0].include_community_preview, true);
    assert.equal(searchRequests[0].community_country_code, "IT");

    // Download omits workspace_id when downloadWorkspaceId is not provided!
    fireEvent.click(view.getByTestId("egms-download-btn-tile-e40n20"));
    await waitFor(() => {
      assert.ok(view.getByTestId("egms-downloaded-notice-tile-e40n20"));
    });
    assert.equal(downloadCalls.length, 1);
    assert.equal("workspace_id" in downloadCalls[0], false);

    // Add to unified map -> insar_product + deck_overlay + deck-top anchor
    fireEvent.click(view.getByTestId("egms-add-map-btn-tile-e40n20"));
    assert.equal(addedLayers.length, 1);
    assert.equal(addedLayers[0]?.origin, "insar_product");
    assert.equal(addedLayers[0]?.renderKind, "deck_overlay");
    assert.equal(addedLayers[0]?.zSlot, UNIFIED_ANCHOR_DECK_TOP);

    // Swipe compare stays disabled for non-swipe-eligible deck layers
    const swipeBtn = view.getByTestId("egms-swipe-btn-tile-e40n20") as HTMLButtonElement;
    assert.equal(swipeBtn.disabled, true);
    fireEvent.click(swipeBtn);
    assert.equal(swipedTileId, null);

    // Switching level to L2a hides ortho buttons and clears stale results
    fireEvent.click(view.getByTestId("egms-level-L2a"));
    assert.equal(view.queryByTestId("egms-ortho-U"), null);
    assert.equal(view.queryByTestId("egms-search-results"), null);
  });

  it("passes explicit downloadWorkspaceId when supplied and rejects blank/invalid bbox without coercion to 0", async () => {
    let searchCalls = 0;
    const downloadCalls: Record<string, unknown>[] = [];
    setEgmsInvokerForTest(async <T,>(command: string, args?: Record<string, unknown>) => {
      if (command === "egms_search_tiles") {
        searchCalls += 1;
        return {
          ok: true,
          credential_status: "set",
          query_ids: ["q1"],
          tile_count: 1,
          tiles: [
            {
              id: "t-1",
              level: "L2a",
              release: "2020-2025",
              filename: "t1.zip",
              intersects_aoi: true,
              overlap_ratio: 1,
              provenance: OFFICIAL_EGMS_PROVENANCE,
            },
          ],
          remote_bboxes_queried: [[11, 43, 12, 44]],
          filtered_out_count: 0,
          release: "2020-2025",
          provenance: OFFICIAL_EGMS_PROVENANCE,
          attribution: EGMS_ATTRIBUTION,
        } as T;
      }
      if (command === "egms_download_tile") {
        downloadCalls.push((args?.request ?? {}) as Record<string, unknown>);
        return {
          workspace_id: "ws-explicit-9",
          saved_path: "/x/t1.zip",
          relative_path: "downloads/egms/t1.zip",
          sidecar_path: "/x/t1.zip.meta.json",
          sidecar_relative_path: "downloads/egms/t1.zip.meta.json",
          filename: "t1.zip",
          bytes_written: 100,
          sha256: "abc",
          zip_entries: 1,
          zip_uncompressed_bytes: 100,
          provenance: OFFICIAL_EGMS_PROVENANCE,
          attribution: EGMS_ATTRIBUTION,
          retrieved_at_utc: "2026-12-31T00:00:00Z",
        } as T;
      }
      throw new Error(`unexpected ${command}`);
    });

    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider>
        <EgmsCatalogPanel downloadWorkspaceId="ws-explicit-9" />
      </I18nProvider>,
    );

    // No default fallback bbox -> blank inputs MUST fail validation without calling IPC
    fireEvent.click(view.getByTestId("egms-search-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("egms-search-error"));
    });
    assert.equal(searchCalls, 0);

    fireEvent.change(view.getByTestId("egms-bbox-west"), { target: { value: "11" } });
    fireEvent.change(view.getByTestId("egms-bbox-south"), { target: { value: "43" } });
    fireEvent.change(view.getByTestId("egms-bbox-east"), { target: { value: "12" } });
    fireEvent.change(view.getByTestId("egms-bbox-north"), { target: { value: "44" } });
    fireEvent.click(view.getByTestId("egms-search-btn"));

    await waitFor(() => {
      assert.ok(view.getByTestId("egms-tile-row-t-1"));
    });
    fireEvent.click(view.getByTestId("egms-download-btn-t-1"));
    await waitFor(() => {
      assert.ok(view.getByTestId("egms-downloaded-notice-t-1"));
    });
    assert.equal(downloadCalls[0].workspace_id, "ws-explicit-9");
  });

  it("supports DataSourceCatalogModal EGMS nav entry (hidden when lockedToGee) and enforces 3-locale parity", async () => {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider>
        <DataSourceCatalogModal
          isOpen={true}
          onClose={() => {}}
          availableSources={[]}
          activeResourceId=""
          onSelectSource={() => {}}
          workingBbox={{ west: 11, south: 43, east: 12, north: 44 }}
          workingGeometry={{
            type: "Polygon",
            coordinates: [[[11, 43], [12, 43], [12, 44], [11, 44], [11, 43]]],
          }}
          mapWorkspaceId="manual"
          workspaceId="ws-live-1"
          closeOnHashChange={false}
        />
      </I18nProvider>,
    );

    const nav = view.getByTestId("catalog-nav-egms");
    fireEvent.click(nav);
    await waitFor(() => {
      assert.ok(view.getByTestId("egms-catalog-panel"));
      assert.ok(view.getByTestId("egms-aoi-polygon-badge"));
    });
    assert.equal((view.getByTestId("egms-bbox-west") as HTMLInputElement).value, "11");
    cleanup();

    const lockedView = render(
      <I18nProvider>
        <DataSourceCatalogModal
          isOpen={true}
          lockedToGee={true}
          onClose={() => {}}
          availableSources={[]}
          activeResourceId=""
          onSelectSource={() => {}}
          closeOnHashChange={false}
        />
      </I18nProvider>,
    );
    assert.equal(lockedView.queryByTestId("catalog-nav-egms"), null);

    // 3-locale parity for settings.egms + errors and panels.egms + errors + catalogModal.egmsNav*
    assert.deepEqual(
      Object.keys(MESSAGES.en.settings.egms.errors).sort(),
      Object.keys(MESSAGES["zh-CN"].settings.egms.errors).sort(),
    );
    assert.deepEqual(
      Object.keys(MESSAGES.ja.settings.egms.errors).sort(),
      Object.keys(MESSAGES["zh-CN"].settings.egms.errors).sort(),
    );
    assert.deepEqual(
      Object.keys(MESSAGES.en.panels.egms.errors).sort(),
      Object.keys(MESSAGES["zh-CN"].panels.egms.errors).sort(),
    );
    assert.deepEqual(
      Object.keys(MESSAGES.ja.panels.egms.errors).sort(),
      Object.keys(MESSAGES["zh-CN"].panels.egms.errors).sort(),
    );

    const zhStrings = [
      ...Object.values(MESSAGES["zh-CN"].settings.egms).filter((v) => typeof v === "string"),
      ...Object.values(MESSAGES["zh-CN"].settings.egms.errors),
      ...Object.values(MESSAGES["zh-CN"].panels.egms).filter((v) => typeof v === "string"),
      ...Object.values(MESSAGES["zh-CN"].panels.egms.errors),
      MESSAGES["zh-CN"].panels.catalogModal.egmsNav,
      MESSAGES["zh-CN"].panels.catalogModal.egmsNavBadge,
    ].join(" ");
    assert.equal(/脚印|足迹|爆发段/.test(zhStrings), false, "zh-CN EGMS strings must use 范围 and Burst only");
    assert.ok(zhStrings.includes("Burst"));
    assert.ok(zhStrings.includes("范围"));
  });

  it("detaches parent aoiGeojson when bbox is manually edited and restores it on Reset to AOI", async () => {
    const requests: EgmsSearchTilesRequest[] = [];
    setEgmsInvokerForTest(async <T,>(command: string, args?: Record<string, unknown>) => {
      if (command === "egms_search_tiles") {
        requests.push(args?.request as EgmsSearchTilesRequest);
        return {
          ok: true,
          credential_status: "set",
          query_ids: ["q1"],
          tile_count: 0,
          tiles: [],
          remote_bboxes_queried: [],
          filtered_out_count: 0,
          release: "2020-2025",
          provenance: OFFICIAL_EGMS_PROVENANCE,
          attribution: EGMS_ATTRIBUTION,
        } as T;
      }
      throw new Error(`unexpected ${command}`);
    });

    const parentPoly = {
      type: "Polygon",
      coordinates: [[[11, 43], [12, 43], [12, 44], [11, 44], [11, 43]]],
    };

    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider>
        <EgmsCatalogPanel defaultBbox={[11, 43, 12, 44]} aoiGeojson={parentPoly} />
      </I18nProvider>,
    );

    assert.ok(view.getByTestId("egms-aoi-polygon-badge"));
    fireEvent.change(view.getByTestId("egms-bbox-west"), { target: { value: "10" } });
    assert.equal(view.queryByTestId("egms-aoi-polygon-badge"), null);
    assert.ok(view.getByTestId("egms-reset-aoi-btn"));

    fireEvent.click(view.getByTestId("egms-search-btn"));
    await waitFor(() => {
      assert.equal(requests.length, 1);
    });
    assert.equal("aoi_geojson" in requests[0], false);
    assert.deepEqual(requests[0].bbox, [10, 43, 12, 44]);

    fireEvent.click(view.getByTestId("egms-reset-aoi-btn"));
    assert.ok(view.getByTestId("egms-aoi-polygon-badge"));
    assert.equal((view.getByTestId("egms-bbox-west") as HTMLInputElement).value, "11");
  });
});
