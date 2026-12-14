import "../../test-utils/setup-dom";
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { fileURLToPath } from "node:url";
import { registerHooks } from "node:module";
import { transformSync } from "esbuild";
import React, { act } from "react";
import { render, fireEvent, cleanup } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { I18nProvider, setCurrentLocale } from "../../i18n";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "../../lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import type { SourceDescriptor } from "../../shell/api/types";
import { updateWorkbenchToolOptions } from "./ManualConditionsPanel";


test("two validated NISAR full scenes create one Store-backed task instead of synchronous geodata downloads", async () => {
  const scopedSource = (url: string): string =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
  const hooks = registerHooks({
    load(url, context, nextLoad) {
      if (url.endsWith("/DesktopWorkbench.tsx") || url.endsWith("/DesktopAgentWorkbench.tsx")) {
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(scopedSource(url), { loader: "tsx", format: "esm" }).code,
        };
      }
      return nextLoad(url, context);
    },
  });
  const { DesktopWorkbench } = await import("./DesktopWorkbench");
  hooks.deregister();

  const resourceId = "science.nisar.l.rslc.provisional.v1";
  const source: SourceDescriptor = {
    resource_id: resourceId,
    group_id: "nisar",
    display_name_zh: "NISAR L-Band",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
    result_cap: 50,
    accounts: [],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
  const storeRequests: Array<Record<string, unknown>> = [];
  const geodataDownloads: Array<Record<string, unknown>> = [];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn" as const,
        geometry: {
          type: "Polygon" as const,
          coordinates: [[[117.1, 31.7], [117.3, 31.7], [117.3, 31.9], [117.1, 31.9], [117.1, 31.7]]],
        },
        bbox: { west: 117.1, south: 31.7, east: 117.3, north: 31.9 },
        crs: "EPSG:4326",
        display_name: "NISAR Store AOI",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "default",
        default_output_root: "/opt/eostage_test/nisar_out",
        max_concurrent_items: 2,
        include_orbit_by_default: false,
        include_dem_by_default: false,
        include_gacos_by_default: false,
      }) as never,
      unified: {
        ...base.application.unified,
        listSources: async () => [source],
        sourceViews: async () => [],
      },
      createAsfFullSceneTask: async (request: Record<string, unknown>) => {
        storeRequests.push(request);
        return {
          task_id: "task-nisar-validated-batch",
          revision: 0,
          created: true,
          status: "queued",
          warning: null,
        };
      },
      openGeodataQuery: async (request: Record<string, unknown>) => {
        const isDownload =
          String(request.tool_name || "") === "download" ||
          String(request.keyword || "").includes("|download");
        if (isDownload) {
          geodataDownloads.push(request);
          throw new Error("synchronous NISAR geodata download must not be used");
        }
        return {
          ok: true,
          dataset: "nisar_products",
          count: 2,
          items: [
            {
              id: "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743",
              title: "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743",
              datetime: "2026-12-06T22:57:43Z",
              product_level: "RSLC",
              product_type: "NISAR_RSLC",
              release_tier: "validated",
              short_name: "NISAR_L1_RSLC_V1",
              collection_concept_id: "C3622236985-ASF",
              href: "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743.h5",
              size_bytes: 26_000_000_000,
              bbox: [117.1, 31.7, 117.3, 31.9],
            },
            {
              id: "NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742",
              title: "NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742",
              datetime: "2026-12-06T22:57:42Z",
              product_level: "RSLC",
              product_type: "NISAR_RSLC",
              release_tier: "validated",
              short_name: "NISAR_L1_RSLC_V1",
              collection_concept_id: "C3622236985-ASF",
              href: "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742.h5",
              size_bytes: 26_800_000_000,
              bbox: [117.1, 31.7, 117.3, 31.9],
            },
          ],
        };
      },
    } as typeof base.application,
  });

  const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};
  try {
    setCurrentLocale("zh-CN");
    updateWorkbenchToolOptions({
      openGeodataOutputDir: "/opt/eostage_test/nisar_out",
      nisarProductLevel: "RSLC",
      nisarReleaseTiers: ["validated"],
    });
    window.location.hash = "#/workbench";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );
    const sourceSelect = await waitFor(() => {
      const select = view.getByTestId("manual-workbench").querySelector(
        `select:has(option[value="${resourceId}"])`,
      ) as HTMLSelectElement | null;
      assert.ok(select);
      return select;
    });
    await act(async () => fireEvent.change(sourceSelect, { target: { value: resourceId } }));
    await waitFor(() => assert.ok(view.container.textContent?.includes("NISAR Store AOI")));
    const searchButton = await waitFor(() => {
      const button = view.getByTestId("btn-start-search") as HTMLButtonElement;
      assert.equal(button.disabled, false);
      return button;
    });
    await act(async () => fireEvent.click(searchButton));

    const firstRow = await waitFor(() => {
      const row = view.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743"]');
      assert.ok(row);
      return row;
    });
    const secondRow = view.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742"]');
    assert.ok(secondRow);
    await act(async () => {
      fireEvent.click(firstRow.querySelector('button[aria-label="勾选"]')!);
      fireEvent.click(secondRow.querySelector('button[aria-label="勾选"]')!);
    });
    const fullDownloadButton = await waitFor(() => {
      const button = Array.from(view.container.querySelectorAll("button")).find(
        (candidate) => candidate.textContent?.includes("完整产品下载"),
      ) as HTMLButtonElement | undefined;
      assert.ok(button);
      assert.equal(button.disabled, false);
      return button;
    });
    await act(async () => fireEvent.click(fullDownloadButton));
    const confirmButton = await waitFor(() => {
      const button = Array.from(document.querySelectorAll("button")).find(
        (candidate) => /创建下载任务|开始下载|确认下载|创建任务/.test(candidate.textContent?.trim() || ""),
      ) as HTMLButtonElement | undefined;
      assert.ok(button);
      return button;
    });
    await act(async () => fireEvent.click(confirmButton));

    await waitFor(() => assert.equal(storeRequests.length, 1, view.container.textContent ?? "no DOM"));
    assert.equal(geodataDownloads.length, 0);
    const items = storeRequests[0].items as Array<{ item_id: string; file_size_bytes: number }>;
    assert.equal(items.length, 2);
    assert.deepEqual(items.map((item) => item.file_size_bytes), [26_000_000_000, 26_800_000_000]);
  } finally {
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});
