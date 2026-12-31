import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  downloadOpenScienceFileToWorkspace,
  downloadOwidToWorkspace,
  inspectOwidChart,
  listOpenScienceRegistries,
  listStacIndexCatalogs,
  queryArcgisLayer,
  resolveOpenScienceFiles,
  resolveOpenScienceRepoFiles,
  searchOpenScienceDatasets,
  type ArcgisLayerQueryResult,
  type OpenScienceDownloadFileResult,
  type OpenScienceFilesResponse,
  type OpenScienceRegistriesResponse,
  type OpenScienceSearchResponse,
  type OwidChartMetadata,
  type OwidMaterializedResult,
} from "./openScienceBridge.ts";

describe("openScienceBridge", () => {
  it("invokes open_science_search with typed request payload", async () => {
    const captured: Array<{ command: string; args: Record<string, unknown> | undefined }> = [];
    const mockResponse: OpenScienceSearchResponse = {
      hits: [],
      total: 0,
      per_source_status: [
        {
          source: "datacite",
          ok: true,
          hit_count: 0,
          total_available: 0,
          elapsed_ms: 12,
          error: null,
        },
      ],
      warnings: [],
    };

    const result = await searchOpenScienceDatasets(
      {
        query: "insar subsidence",
        sources: ["datacite", "stac_index"],
        year_from: 2022,
        page: 1,
        page_size: 20,
      },
      async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
        captured.push({ command, args });
        return mockResponse as T;
      },
    );

    assert.equal(captured.length, 1);
    assert.equal(captured[0]?.command, "open_science_search");
    assert.deepEqual(captured[0]?.args, {
      request: {
        query: "insar subsidence",
        sources: ["datacite", "stac_index"],
        year_from: 2022,
        page: 1,
        page_size: 20,
      },
    });
    assert.equal(result.total, 0);
  });

  it("invokes open_science_resolve_files with doi_or_id and exposes resolveOpenScienceRepoFiles alias", async () => {
    assert.equal(resolveOpenScienceRepoFiles, resolveOpenScienceFiles);
    const captured: Array<{ command: string; args: Record<string, unknown> | undefined }> = [];
    const mockResponse: OpenScienceFilesResponse = {
      doi_or_id: "10.5281/zenodo.123456",
      source: "zenodo",
      resolved_repo: "zenodo:123456",
      files: [],
    };

    const result = await resolveOpenScienceRepoFiles(
      { doi_or_id: "10.5281/zenodo.123456" },
      async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
        captured.push({ command, args });
        return mockResponse as T;
      },
    );

    assert.equal(captured.length, 1);
    assert.equal(captured[0]?.command, "open_science_resolve_files");
    assert.deepEqual(captured[0]?.args, {
      request: { doi_or_id: "10.5281/zenodo.123456" },
    });
    assert.equal(result.resolved_repo, "zenodo:123456");
  });

  it("lists STAC Index catalogs via listStacIndexCatalogs with default or custom query", async () => {
    const captured: Array<{ command: string; args: Record<string, unknown> | undefined }> = [];
    const mockResponse: OpenScienceSearchResponse = {
      hits: [],
      total: 0,
      per_source_status: [
        {
          source: "stac_index",
          ok: true,
          hit_count: 0,
          total_available: 0,
          elapsed_ms: 8,
          error: null,
        },
      ],
      warnings: [],
    };

    const invoker = async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
      captured.push({ command, args });
      return mockResponse as T;
    };

    await listStacIndexCatalogs(undefined, 25, invoker);
    await listStacIndexCatalogs("sentinel", 10, invoker);

    assert.equal(captured.length, 2);
    assert.deepEqual(captured[0], {
      command: "open_science_search",
      args: {
        request: {
          query: "https",
          sources: ["stac_index"],
          page: 1,
          page_size: 25,
        },
      },
    });
    assert.deepEqual(captured[1], {
      command: "open_science_search",
      args: {
        request: {
          query: "sentinel",
          sources: ["stac_index"],
          page: 1,
          page_size: 10,
        },
      },
    });
  });

  it("rejects when invoked outside Tauri desktop host without custom invoker", async () => {
    await assert.rejects(
      () => searchOpenScienceDatasets({ query: "sentinel-1" }),
      /desktop application host/i,
    );
    await assert.rejects(
      () => resolveOpenScienceFiles({ doi_or_id: "10.5281/zenodo.1" }),
      /desktop application host/i,
    );
    await assert.rejects(
      () =>
        downloadOpenScienceFileToWorkspace({
          download_url: "https://zenodo.org/records/1/files/a.tif",
          filename: "a.tif",
        }),
      /desktop application host/i,
    );
  });

  it("invokes open_science_download_file_to_workspace with typed request payload", async () => {
    const captured: Array<{ command: string; args: Record<string, unknown> | undefined }> = [];
    const mockResult: OpenScienceDownloadFileResult = {
      workspace_id: "ws-1",
      saved_path: "/ws/downloads/open_science/a.tif",
      relative_path: "downloads/open_science/a.tif",
      filename: "a.tif",
      bytes_written: 128,
      checksum_status: "verified_sha256",
      computed_sha256: "a".repeat(64),
      computed_md5: null,
      expected_checksum: `sha256:${"a".repeat(64)}`,
    };
    const res = await downloadOpenScienceFileToWorkspace(
      {
        download_url: "https://zenodo.org/records/1/files/a.tif",
        filename: "a.tif",
        checksum: `sha256:${"a".repeat(64)}`,
      },
      async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
        captured.push({ command, args });
        return mockResult as T;
      },
    );
    assert.equal(captured.length, 1);
    assert.equal(captured[0]?.command, "open_science_download_file_to_workspace");
    assert.equal(res.checksum_status, "verified_sha256");
    assert.equal(res.relative_path, "downloads/open_science/a.tif");
  });

  it("invokes Phase 2 IPC commands (registries, OWID inspect/download, ArcGIS query)", async () => {
    const captured: Array<{ command: string; args: Record<string, unknown> | undefined }> = [];
    const mockRegistries: OpenScienceRegistriesResponse = {
      ckan_portals: [
        {
          id: "data_gov_us",
          display_name: "Data.gov (United States)",
          region: "US",
          api_base_url: "https://catalog.data.gov/api/3/action",
          landing_base_url: "https://catalog.data.gov/dataset",
          spatial_param_mode: "ext_bbox",
          ckan_major_version: 2,
          trusted_download_hosts: ["catalog.data.gov"],
          default_enabled: true,
        },
      ],
      arcgis_layers: [
        {
          id: "ntad_bridges",
          portal_id: "bts_ntad",
          display_name: "NTAD National Bridge Inventory (NBI)",
          publisher: "BTS",
          category: "linear_infrastructure",
          geometry_type: "Point",
          service_url: "https://services.arcgis.com/example/FeatureServer/0",
          out_fields: ["OBJECTID"],
          default_max_record_count: 1000,
          default_style: { color: "#f59e0b", radius: 4 },
        },
      ],
      curated_providers: [{ provider_id: "pangaea", publisher: "PANGAEA", pick_count: 1 }],
      curated_picks: [],
    };
    const mockOwidMeta: OwidChartMetadata = {
      slug: "co2-emissions",
      title: "CO2 Emissions",
      subtitle: null,
      citation: "Global Carbon Project",
      license: "CC-BY-4.0",
      date_downloaded: "2026-01-01",
      columns: [{ key: "co2", title_short: "CO2", unit: "tonnes" }],
      csv_url: "https://ourworldindata.org/grapher/co2-emissions.csv",
      metadata_url: "https://ourworldindata.org/grapher/co2-emissions.metadata.json",
      landing_url: "https://ourworldindata.org/grapher/co2-emissions",
    };
    const mockOwidMat: OwidMaterializedResult = {
      workspace_id: "ws-1",
      slug: "co2-emissions",
      title: "CO2 Emissions",
      citation: "Global Carbon Project",
      units: ["tonnes"],
      csv_saved_path: "/ws/downloads/open_science/owid/co2-emissions.csv",
      csv_relative_path: "downloads/open_science/owid/co2-emissions.csv",
      meta_saved_path: "/ws/downloads/open_science/owid/co2-emissions.meta.json",
      meta_relative_path: "downloads/open_science/owid/co2-emissions.meta.json",
      csv_bytes_written: 256,
      csv_sha256: "b".repeat(64),
      meta_bytes_written: 512,
      retrieved_at_utc: "2026-01-01T00:00:00Z",
    };
    const mockArcgisRes: ArcgisLayerQueryResult = {
      layer_id: "ntad_bridges",
      portal_id: "bts_ntad",
      display_name: "NTAD Bridges",
      publisher: "BTS",
      geometry_type: "Point",
      feature_collection: { type: "FeatureCollection", features: [] },
      feature_count: 12,
      vertex_count: 12,
      pages_fetched: 1,
      bytes_fetched: 2048,
      truncated: true,
      truncation_reason: "truncated_result: reached feature limit",
      default_style: { color: "#f59e0b", radius: 4 },
      workspace_relative_path: "downloads/open_science/arcgis/ntad_bridges_abcdef012345.geojson",
    };

    const invoker = async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
      captured.push({ command, args });
      if (command === "open_science_list_registries") return mockRegistries as T;
      if (command === "open_science_inspect_owid") return mockOwidMeta as T;
      if (command === "open_science_download_owid_to_workspace") return mockOwidMat as T;
      if (command === "open_science_query_arcgis_layer") return mockArcgisRes as T;
      throw new Error(`unexpected command ${command}`);
    };

    const reg = await listOpenScienceRegistries(invoker);
    assert.equal(reg.ckan_portals[0]?.id, "data_gov_us");

    const meta = await inspectOwidChart("co2-emissions", invoker);
    assert.equal(meta.citation, "Global Carbon Project");

    const mat = await downloadOwidToWorkspace("co2-emissions", { workspaceId: "ws-1" }, invoker);
    assert.equal(mat.meta_relative_path, "downloads/open_science/owid/co2-emissions.meta.json");

    const vec = await queryArcgisLayer(
      { layer_id: "ntad_bridges", bbox: [-122.5, 37.5, -122.0, 38.0], save_to_workspace: true },
      invoker,
    );
    assert.equal(vec.truncated, true);
    assert.equal(vec.feature_count, 12);

    assert.deepEqual(
      captured.map((c) => c.command),
      [
        "open_science_list_registries",
        "open_science_inspect_owid",
        "open_science_download_owid_to_workspace",
        "open_science_query_arcgis_layer",
      ],
    );
    assert.deepEqual(captured[1]?.args, { slug: "co2-emissions" });
    assert.deepEqual(captured[2]?.args, {
      slug: "co2-emissions",
      workspaceRoot: null,
      workspaceId: "ws-1",
    });

    await assert.rejects(() => listOpenScienceRegistries(), /desktop application host/i);
    await assert.rejects(() => inspectOwidChart("co2"), /desktop application host/i);
    await assert.rejects(() => downloadOwidToWorkspace("co2"), /desktop application host/i);
    await assert.rejects(
      () => queryArcgisLayer({ layer_id: "ntad_bridges", bbox: [-122.5, 37.5, -122.0, 38.0] }),
      /desktop application host/i,
    );
  });
});
