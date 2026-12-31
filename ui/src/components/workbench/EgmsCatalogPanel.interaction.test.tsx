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

afterEach(() => {
  cleanup();
  setEgmsInvokerForTest(null);
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
});

describe("EgmsCatalogPanel", () => {
  it("supports level/ortho/release/mirror controls, search, download, add-to-map, and swipe callbacks", async () => {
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
          credential_status: req.include_community_preview ? "none" : "set",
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
              provenance: req.include_community_preview
                ? COMMUNITY_MIRROR_PROVENANCE
                : OFFICIAL_EGMS_PROVENANCE,
            },
          ],
          remote_bboxes_queried: [[11.0, 43.0, 11.5, 43.5]],
          filtered_out_count: 2,
          release: req.release ?? "2020-2025",
          provenance: req.include_community_preview
            ? COMMUNITY_MIRROR_PROVENANCE
            : OFFICIAL_EGMS_PROVENANCE,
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
          workspace_id: "manual",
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
          workspaceId="manual"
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
            cells: [
              { cellId: "c1", lon: 11.1, lat: 43.1, meanVelocityMmYr: 0.0 },
              { cellId: "c2", lon: 11.2, lat: 43.2, meanVelocityMmYr: -7.5 },
            ],
          })}
        />
      </I18nProvider>,
    );

    // Attribution footer always visible
    assert.ok(view.getByTestId("egms-attribution-footer").textContent?.includes(EGMS_ATTRIBUTION));

    // Official mode badge initially
    assert.ok(view.getByTestId("egms-provenance-badge").textContent?.includes("Official Copernicus"));

    // Toggle L3 East-West component
    fireEvent.click(view.getByTestId("egms-ortho-E"));

    // Switching to archived release shows notice
    fireEvent.change(view.getByTestId("egms-release-select"), { target: { value: "2019-2023" } });
    assert.ok(view.getByTestId("egms-archived-release-notice"));

    // Opt-in Community Preview Mirror switches provenance badge and reveals country code input
    fireEvent.click(view.getByTestId("egms-mirror-toggle"));
    assert.ok(
      view.getByTestId("egms-provenance-badge").textContent?.includes(COMMUNITY_MIRROR_PROVENANCE),
    );
    fireEvent.change(view.getByTestId("egms-country-code-input"), { target: { value: "it" } });

    // Search
    fireEvent.click(view.getByTestId("egms-search-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("egms-tile-row-tile-e40n20"));
    });
    assert.ok(view.getByTestId("egms-mirror-hints"));
    assert.equal(searchRequests[0].level, "L3");
    assert.equal(searchRequests[0].ortho_component, "E");
    assert.equal(searchRequests[0].release, "2019-2023");
    assert.equal(searchRequests[0].include_community_preview, true);
    assert.equal(searchRequests[0].community_country_code, "IT");

    // Download
    fireEvent.click(view.getByTestId("egms-download-btn-tile-e40n20"));
    await waitFor(() => {
      assert.ok(view.getByTestId("egms-downloaded-notice-tile-e40n20"));
    });
    assert.equal(downloadCalls.length, 1);
    assert.equal(downloadCalls[0].tile_id, "tile-e40n20");

    // Add to unified map -> verify insar_product + deck_overlay + deck-top anchor
    fireEvent.click(view.getByTestId("egms-add-map-btn-tile-e40n20"));
    assert.equal(addedLayers.length, 1);
    assert.equal(addedLayers[0]?.origin, "insar_product");
    assert.equal(addedLayers[0]?.renderKind, "deck_overlay");
    assert.equal(addedLayers[0]?.zSlot, UNIFIED_ANCHOR_DECK_TOP);

    // Swipe compare callback
    fireEvent.click(view.getByTestId("egms-swipe-btn-tile-e40n20"));
    assert.equal(swipedTileId, "tile-e40n20");

    // Switching level to L2a hides L3 ortho component buttons
    fireEvent.click(view.getByTestId("egms-level-L2a"));
    assert.equal(view.queryByTestId("egms-ortho-U"), null);
  });

  it("validates bbox bounds and enforces EGMS 3-locale parity without banned zh-CN words", async () => {
    let called = false;
    setEgmsInvokerForTest(async () => {
      called = true;
      throw new Error("should not be called");
    });

    window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
    const view = render(
      <I18nProvider>
        <EgmsCatalogPanel defaultBbox={[12, 43, 11, 44]} />
      </I18nProvider>,
    );

    fireEvent.click(view.getByTestId("egms-search-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("egms-search-error"));
    });
    assert.equal(called, false);

    // 3-locale key parity for settings.egms & panels.egms
    const zhSettingsKeys = Object.keys(MESSAGES["zh-CN"].settings.egms).sort();
    const enSettingsKeys = Object.keys(MESSAGES.en.settings.egms).sort();
    const jaSettingsKeys = Object.keys(MESSAGES.ja.settings.egms).sort();
    assert.deepEqual(enSettingsKeys, zhSettingsKeys);
    assert.deepEqual(jaSettingsKeys, zhSettingsKeys);

    const zhPanelKeys = Object.keys(MESSAGES["zh-CN"].panels.egms).sort();
    const enPanelKeys = Object.keys(MESSAGES.en.panels.egms).sort();
    const jaPanelKeys = Object.keys(MESSAGES.ja.panels.egms).sort();
    assert.deepEqual(enPanelKeys, zhPanelKeys);
    assert.deepEqual(jaPanelKeys, zhPanelKeys);

    // Mandatory terminology check in zh-CN: never use banned footprint synonyms
    const zhJoined = [
      ...Object.values(MESSAGES["zh-CN"].settings.egms),
      ...Object.values(MESSAGES["zh-CN"].panels.egms),
    ].join(" ");
    assert.equal(/脚印|足迹/.test(zhJoined), false, "zh-CN EGMS strings must use 范围 only");
    assert.ok(zhJoined.includes("范围"));
  });
});
