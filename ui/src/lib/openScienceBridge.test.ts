import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  downloadOpenScienceFileToWorkspace,
  listStacIndexCatalogs,
  resolveOpenScienceFiles,
  resolveOpenScienceRepoFiles,
  searchOpenScienceDatasets,
  type OpenScienceDownloadFileResult,
  type OpenScienceFilesResponse,
  type OpenScienceSearchResponse,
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
});
