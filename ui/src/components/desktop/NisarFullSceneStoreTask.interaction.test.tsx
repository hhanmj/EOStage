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


test("two validated NISAR full scenes create one Store-backed task and preserve Earthdata auth failures on retry", async () => {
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
  const earthdataMessage = "未配置 NASA Earthdata 账号凭据，请先在设置中登录或配置 Earthdata 账号后再重试";
  let failEarthdata = false;
  let earthdataAttempts = 0;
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
        if (failEarthdata) {
          earthdataAttempts += 1;
          throw {
            code: "EARTHDATA_ACCOUNT_LOGIN_REQUIRED",
            message_zh: earthdataMessage,
            needs_account: "earthdata",
            retryable: false,
          };
        }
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

    failEarthdata = true;
    await act(async () => fireEvent.click(searchButton));
    const retryRows = await waitFor(() => {
      const first = view.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743"]');
      const second = view.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742"]');
      assert.ok(first);
      assert.ok(second);
      return [first, second];
    });
    await act(async () => {
      for (const row of retryRows) fireEvent.click(row.querySelector('button[aria-label="勾选"]')!);
    });
    const retryFullDownloadButton = await waitFor(() => {
      const button = Array.from(view.container.querySelectorAll("button")).find(
        (candidate) => candidate.textContent?.includes("完整产品下载"),
      ) as HTMLButtonElement | undefined;
      assert.ok(button);
      assert.equal(button.disabled, false);
      return button;
    });
    await act(async () => fireEvent.click(retryFullDownloadButton));
    const retryConfirmButton = await waitFor(() => {
      const button = Array.from(document.querySelectorAll("button")).find(
        (candidate) => /创建下载任务|开始下载|确认下载|创建任务/.test(candidate.textContent?.trim() || ""),
      ) as HTMLButtonElement | undefined;
      assert.ok(button);
      return button;
    });
    await act(async () => fireEvent.click(retryConfirmButton));
    await waitFor(() => {
      const alert = document.querySelector('[data-download-preparation-card] [role="alert"]');
      assert.ok(alert?.textContent?.includes(earthdataMessage), alert?.textContent ?? "no preparation alert");
      assert.equal(earthdataAttempts, 1);
    });
    const retryPreparation = await waitFor(() => {
      const button = document.querySelector('[data-testid="prep-retry-btn"]') as HTMLButtonElement | null;
      assert.ok(button);
      assert.equal(button.disabled, false);
      return button;
    });
    await act(async () => fireEvent.click(retryPreparation));
    await waitFor(() => {
      assert.equal(earthdataAttempts, 2);
      const text = view.container.textContent ?? "";
      assert.ok(text.split(earthdataMessage).length - 1 >= 2, "card and inline Retry notice must both keep the specific auth reason");
      assert.doesNotMatch(text, /建任务失败，请检查所选数据及输出路径/);
    });
  } finally {
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});

test("two direct Validated NISAR RSLC scenes create one Store-backed V2 AOI subset task without a prior batch", async () => {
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
    display_name_zh: "NISAR L-Band Validated",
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
  const subsetRequests: Array<Record<string, any>> = [];
  let reportedSelectedCount = 2;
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
      createNisarSubsetTaskFromScenesV2: async (request: Record<string, unknown>) => {
        subsetRequests.push(request);
        const taskId = String(request.task_id);
        return {
          ok: true,
          readiness: { contract: "application.v1", status: "ready", store_schema_version: 11 },
          core: {
            readiness: { schema_version: 11, ready: true },
            workspace_context: null,
            region_aoi: null,
            region_aois: [],
            dem_source_identity: null,
            legacy_task_warnings: [],
            workbench: null,
            tasks: [{
              task_id: taskId,
              batch_id: "nisar-direct-subset-batch",
              provider_id: "asf.nasa.earthdata",
              created_at: String(request.created_at),
              status: "queued",
              revision: 0,
              updated_at: String(request.created_at),
              selected_count: reportedSelectedCount,
              checked_count: reportedSelectedCount,
              active_count: 0,
              paused_count: 0,
              queued_count: 2,
              completed_count: 0,
              failed_count: 0,
              skipped_count: 0,
              cancelled_count: 0,
              terminal_bytes: 0,
              active_bytes: 0,
              other_bytes: 0,
              transferred_bytes: 0,
              total_bytes: null,
              bytes_per_second: 0,
              transfer_active_millis: 0,
              active_item: null,
              output_root: request.output_root,
              layout: request.layout,
              operation: null,
              actionable: true,
            }],
          },
        };
      },
      openGeodataQuery: async () => ({
        ok: true,
        dataset: "nisar_products",
        count: 2,
        items: [
          {
            id: "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743_P05036_N_P_J_001",
            title: "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743_P05036_N_P_J_001",
            datetime: "2026-12-06T22:57:43Z",
            product_level: "RSLC",
            product_type: "NISAR_RSLC",
            release_tier: "validated",
            short_name: "NISAR_L1_RSLC_V1",
            collection_concept_id: "C3622236985-ASF",
            crid: "P05036",
            product_specification_version: "1.0.20",
            frequency_a_polarization: "VV+VH",
            href: "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743_P05036_N_P_J_001.h5",
            size_bytes: 26_000_000_000,
            bbox: [117.1, 31.7, 117.3, 31.9],
          },
          {
            id: "NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742_P05036_N_P_J_001",
            title: "NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742_P05036_N_P_J_001",
            datetime: "2026-12-06T22:57:42Z",
            product_level: "RSLC",
            product_type: "NISAR_RSLC",
            release_tier: "validated",
            short_name: "NISAR_L1_RSLC_V1",
            collection_concept_id: "C3622236985-ASF",
            crid: "P05036",
            product_specification_version: "1.0.20",
            frequency_a_polarization: "VV+VH",
            frequency_b_polarization: "VV",
            href: "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742_P05036_N_P_J_001.h5",
            size_bytes: 26_800_000_000,
            bbox: [117.1, 31.7, 117.3, 31.9],
          },
        ],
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
    const rows = await waitFor(() => {
      const first = view.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743_P05036_N_P_J_001"]');
      const second = view.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742_P05036_N_P_J_001"]');
      assert.ok(first, view.container.textContent ?? "no workbench text");
      assert.ok(second, view.container.textContent ?? "no workbench text");
      return [first, second];
    });
    await act(async () => {
      for (const row of rows) fireEvent.click(row.querySelector('button[aria-label="勾选"]')!);
    });
    const subsetButton = await waitFor(() => {
      const button = Array.from(view.container.querySelectorAll("button")).find(
        (candidate) => candidate.textContent?.includes("AOI 裁剪下载"),
      ) as HTMLButtonElement | undefined;
      assert.ok(button);
      assert.equal(button.disabled, false);
      return button;
    });
    await act(async () => fireEvent.click(subsetButton));
    const modal = await waitFor(() => view.getByTestId("nisar-multilevel-subset-modal"));
    const frequencyA = modal.querySelector('[data-testid="nisar-multilevel-frequency-frequencyA"]') as HTMLInputElement;
    const frequencyB = modal.querySelector('[data-testid="nisar-multilevel-frequency-frequencyB"]') as HTMLInputElement;
    assert.equal(frequencyA.checked, true);
    assert.equal(frequencyB.checked, true);
    const labels = Array.from(modal.querySelectorAll("label"));
    const vvLabel = labels.find((label) => label.textContent?.includes("VV 同极化"));
    const vhLabel = labels.find((label) => label.textContent?.includes("VH 交叉极化"));
    assert.ok(vvLabel, "VV must be populated from direct scene metadata");
    assert.ok(vhLabel, "VH must be populated from direct scene metadata");
    assert.equal(labels.some((label) => label.textContent?.includes("HH 同极化")), false);
    assert.equal((vvLabel.querySelector('input[type="checkbox"]') as HTMLInputElement).checked, true);
    assert.equal((vhLabel.querySelector('input[type="checkbox"]') as HTMLInputElement).checked, false);
    await act(async () => fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn")));
    await waitFor(() => assert.equal(subsetRequests.length, 1, modal.textContent ?? "no modal text"));
    assert.equal((subsetRequests[0].items as unknown[]).length, 2);
    assert.deepEqual(subsetRequests[0].selected_frequencies, ["A", "B"]);
    assert.deepEqual(subsetRequests[0].selected_polarizations, ["VV"]);
    assert.doesNotMatch(view.container.textContent ?? "", /V2 裁剪任务通道缺失|批次或版本缺失/);
    await waitFor(() => assert.equal(view.queryByTestId("nisar-multilevel-subset-modal"), null));

    reportedSelectedCount = 1;
    await act(async () => fireEvent.click(searchButton));
    const partialRows = await waitFor(() => {
      const first = view.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743_P05036_N_P_J_001"]');
      const second = view.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742_P05036_N_P_J_001"]');
      assert.ok(first);
      assert.ok(second);
      return [first, second];
    });
    await act(async () => {
      for (const row of partialRows) fireEvent.click(row.querySelector('button[aria-label="勾选"]')!);
    });
    const partialSubsetButton = await waitFor(() => {
      const button = Array.from(view.container.querySelectorAll("button")).find(
        (candidate) => candidate.textContent?.includes("AOI 裁剪下载"),
      ) as HTMLButtonElement | undefined;
      assert.ok(button);
      return button;
    });
    await act(async () => fireEvent.click(partialSubsetButton));
    await waitFor(() => assert.ok(view.getByTestId("nisar-multilevel-subset-modal")));
    await act(async () => fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn")));
    await waitFor(() => assert.equal(subsetRequests.length, 2));
    await waitFor(() => assert.equal(view.queryByTestId("nisar-multilevel-subset-modal"), null));
    assert.doesNotMatch(view.container.textContent ?? "", /NISAR 裁剪任务尚未进入可调度状态/);
  } finally {
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});
