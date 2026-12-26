import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  resolveOpenScienceFiles,
  searchOpenScienceDatasets,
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

  it("invokes open_science_resolve_files with doi_or_id", async () => {
    const captured: Array<{ command: string; args: Record<string, unknown> | undefined }> = [];
    const mockResponse: OpenScienceFilesResponse = {
      doi_or_id: "10.5281/zenodo.123456",
      source: "zenodo",
      resolved_repo: "zenodo:123456",
      files: [],
    };

    const result = await resolveOpenScienceFiles(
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

  it("rejects when invoked outside Tauri desktop host without custom invoker", async () => {
    await assert.rejects(
      () => searchOpenScienceDatasets({ query: "sentinel-1" }),
      /desktop application host/i,
    );
    await assert.rejects(
      () => resolveOpenScienceFiles({ doi_or_id: "10.5281/zenodo.1" }),
      /desktop application host/i,
    );
  });
});
