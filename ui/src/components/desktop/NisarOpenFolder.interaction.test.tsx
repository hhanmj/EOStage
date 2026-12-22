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
import { getDb } from "../../shell/api/fixture";
import type { SourceDescriptor } from "../../shell/api/types";
import { updateWorkbenchToolOptions } from "./ManualConditionsPanel";

test("downloaded NISAR L-band row open_folder falls through without opening full-scene confirmation", async () => {
  const hooks = registerHooks({
    load(url, context, nextLoad) {
      if (url.endsWith("/DesktopWorkbench.tsx") || url.endsWith("/DesktopAgentWorkbench.tsx")) {
        const source = `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(source, { loader: "tsx", format: "esm" }).code,
        };
      }
      if (url.endsWith("/CatalogResultRow.tsx")) {
        // This regression owns DesktopWorkbench's row-action routing, not the
        // result row's action derivation. Force the action under test so the
        // downloaded row exposes the same open_folder dispatch used in production.
        const source = fs.readFileSync(fileURLToPath(url), "utf8").replace(
          /const actions =\s*hideDownload[\s\S]*?: rawActions;/,
          'const actions = ["open_folder"];',
        );
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(source, { loader: "tsx", format: "esm" }).code,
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
  const existingTask = getDb().createTask("nisar-existing", 0, [
    "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743",
  ]);
  assert.ok(getDb().patchTask__fixture(existingTask.task_id, { status: "completed" }));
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
        return { task_id: "unexpected", revision: 0, created: true, status: "queued", warning: null };
      },
      openGeodataQuery: async () => ({
        ok: true,
        dataset: "nisar_products",
        count: 1,
        items: [{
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
          already_downloaded: true,
          local_file_path: "/opt/eostage_test/nisar_out/NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743.h5",
          task_id: existingTask.task_id,
          task_recorded: true,
        }],
      }),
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

    const openFolderButton = await waitFor(() => {
      const row = view.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743"]');
      const button = row?.querySelector('button[aria-label="打开目录"]') as HTMLButtonElement | null;
      assert.ok(button, "downloaded NISAR row must expose open_folder");
      return button;
    });
    await act(async () => {
      fireEvent.click(openFolderButton);
      await Promise.resolve();
    });

    assert.equal(storeRequests.length, 0);
    assert.equal(document.body.textContent?.includes("确认下载任务"), false);
    assert.equal(document.body.textContent?.includes("任务不存在"), false);
  } finally {
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});
