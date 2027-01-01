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
import { resetLastDownloadDirCacheForTests } from "../../lib/lastDownloadDir";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import type { SourceDescriptor } from "../../shell/api/types";
import { updateWorkbenchToolOptions } from "./ManualConditionsPanel";

test.afterEach(() => {
  resetLastDownloadDirCacheForTests();
});

function stubScrollIntoView(): () => void {
  const candidates = [
    globalThis.HTMLElement?.prototype,
    globalThis.Element?.prototype,
    window.HTMLElement?.prototype,
    window.Element?.prototype,
  ].filter((proto): proto is Element => Boolean(proto));
  const targets = Array.from(new Set(candidates));
  const saved = targets.map((proto) => ({
    proto,
    descriptor: Object.getOwnPropertyDescriptor(proto, "scrollIntoView"),
  }));
  for (const proto of targets) {
    Object.defineProperty(proto, "scrollIntoView", {
      value: () => {},
      configurable: true,
      writable: true,
    });
  }
  return () => {
    for (const { proto, descriptor } of saved.reverse()) {
      if (descriptor) {
        Object.defineProperty(proto, "scrollIntoView", descriptor);
      } else {
        delete (proto as unknown as Record<string, unknown>).scrollIntoView;
      }
    }
  };
}

function buildPausedNisarTaskSummary(taskId: string, outputRoot: string, revision = 1) {
  return {
    task_id: taskId,
    batch_id: `batch-${taskId}`,
    provider_id: "asf.nasa.earthdata",
    dataset_id: "sar.nisar.l.rslc.validated.v1",
    task_type: "nisar_subset",
    created_at: "2026-12-06T22:57:43Z",
    updated_at: "2026-12-06T22:57:44Z",
    status: "paused" as const,
    revision,
    selected_count: 1,
    delivery_requested_count: 1,
    delivery_rejected_count: 0,
    checked_count: 0,
    active_count: 0,
    paused_count: 1,
    queued_count: 0,
    completed_count: 0,
    failed_count: 0,
    skipped_count: 0,
    cancelled_count: 0,
    terminal_bytes: 0,
    active_bytes: 0,
    other_bytes: 0,
    transferred_bytes: 0,
    total_bytes: 1024,
    bytes_per_second: 0,
    transfer_active_millis: 0,
    network_bytes_received: 0,
    source_total_bytes: 1024,
    reusable_verified_bytes: 0,
    reused_verified_bytes: 0,
    active_item: null,
    output_root: outputRoot,
    layout: "direct" as const,
    operation: null,
    actionable: true,
  };
}

function buildBatchNisarStoreItem() {
  const providerId = "asf.nasa.earthdata";
  const collectionId = "C2853145197-ASF";
  const profileId = "asf.nisar.l.rslc.provisional.v1";
  const identityRuleId = "asf.nisar.cmr-granule.v1";
  const filenameRuleId = "asf.nisar.rslc-hdf5.v1";
  const resolverPolicyId = "asf.nisar.earthdata-complete-hdf5.v2";
  const productId = "G9900000001-ASF";
  const displayName = "NISAR_L1_PR_RSLC_BATCH_01";
  const itemId = `PROVIDER::${providerId}::COLLECTION::${collectionId}::ITEM::${productId}`;
  const primaryKey = "science-rslc-hdf5";
  const primaryFile = `${displayName}.h5`;
  const primaryUrl = `https://nisar.asf.earthdatacloud.nasa.gov/products/${primaryFile}`;
  return {
    item_id: itemId,
    provider_id: providerId,
    display_name: displayName,
    acquisition_datetime: "2026-06-18T10:00:00Z",
    footprint_geojson: {
      type: "Polygon",
      coordinates: [[[117.0, 31.5], [117.5, 31.5], [117.5, 32.0], [117.0, 32.0], [117.0, 31.5]]],
    },
    metadata: {
      dataset: "sar.nisar.l.rslc.provisional.v1",
      logical_dataset: "sar.nisar.l.rslc.provisional.v1",
      native_collection_id: collectionId,
      collection_profile_id: profileId,
      identity_rule_id: identityRuleId,
      filename_rule_id: filenameRuleId,
      delivery_model: "archive_first",
      resolver_policy_id: resolverPolicyId,
      provider_product_id: productId,
      provider_product_key: itemId,
      product_family: "NISAR_L1_RSLC_PROVISIONAL_V1",
      processing_level: "RSLC",
      quality_status: "Provisional",
      source_kind: "sar",
      product_kind: "sar_product",
      properties: {
        provider_product_key: itemId,
        provider_product_id: productId,
        cmr_granule_concept_id: productId,
        producer_granule_id: displayName,
        asf_product_id: displayName,
        logical_dataset: "sar.nisar.l.rslc.provisional.v1",
        collection_concept_id: collectionId,
        collection_short_name: "NISAR_L1_RSLC_PROVISIONAL_V1",
        collection_version: "1",
        collection_profile_id: profileId,
        identity_rule_id: identityRuleId,
        filename_rule_id: filenameRuleId,
        resolver_policy_id: resolverPolicyId,
        processing_level: "RSLC",
        science_level: "L1",
        quality_status: "Provisional",
        production_configuration: "PR",
        band: "L",
        crid: "P05023",
        product_specification_version: "1.5.0",
        product_specification_profile_registry_version: 1,
        pge_version: "5.0.23",
        frame_coverage: "PARTIAL",
        frame: 112,
        track: 37,
        relative_orbit: 37,
        flight_direction: "ASCENDING",
        look_direction: "RIGHT",
        range_bandwidth: "20+5",
        joint_observation: true,
        acquisition_end_utc: "2026-06-18T10:01:30Z",
        primary_asset_key: primaryKey,
        preview_available: false,
        full_product: true,
        frequency_a_polarization: "HH+HV",
        frequency_b_polarization: "HH",
      },
      assets: [
        {
          asset_key: primaryKey,
          stable_asset_key: `${itemId}::ASSET::${primaryKey}`,
          role: "primary",
          native_roles: ["ARCHIVE:HDF5", "GET DATA", "GET DATA VIA DIRECT ACCESS"],
          file_name: primaryFile,
          media_type: "application/x-hdf5",
          size_bytes: 12_000_000_000,
          checksum: {
            algorithm: "SHA-256",
            value: "f2c78f09a49e5f1f304b19f930dfed10f197d235e383075e8377ddaa7c33d181",
          },
          routes: [{ scheme: "https", locator: primaryUrl }],
          native_evidence: {
            archive_name: primaryFile,
            product_match: true,
            url_types: ["GET DATA", "GET DATA VIA DIRECT ACCESS"],
            url_subtypes: [],
            formats: ["HDF5"],
          },
        },
      ],
    },
    payload: {},
    asset_access: {
      reference: {
        provider_id: providerId,
        collection_id: collectionId,
        provider_product_id: productId,
        provider_product_key: itemId,
        canonical_product_key: null,
        asset_key: primaryKey,
        stable_asset_key: `${itemId}::ASSET::${primaryKey}`,
      },
      descriptor: {
        resolver_id: "earthdata_https",
        scheme: "earthdata_https",
        stable_href: primaryUrl,
        requires_credentials: true,
        credential_profile: "earthdata-default",
        resolver_parameters: {},
      },
      role: "primary",
      file_name: primaryFile,
      expected_size_bytes: 12_000_000_000,
      checksum_algorithm: "SHA256",
      checksum_value: "f2c78f09a49e5f1f304b19f930dfed10f197d235e383075e8377ddaa7c33d181",
    },
    execution_policy: {
      authority: "resolver_authoritative",
      policy_id: resolverPolicyId,
      collection_profile_id: profileId,
    },
  };
}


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

  const restoreScrollIntoView = stubScrollIntoView();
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
    restoreScrollIntoView();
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
            product_specification_version: "1.6.0",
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
            product_specification_version: "1.6.0",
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

  const restoreScrollIntoView = stubScrollIntoView();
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
    restoreScrollIntoView();
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});

test("NISAR RSLC Windows subset submit closes cleanly when CoreRestore includes operation.bbox and reuses task_id on retry", async () => {
  cleanup();
  setCurrentLocale("zh-CN");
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

  const subsetRequests: Array<Record<string, unknown>> = [];
  let failOnce = true;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn" as const,
        geometry: {
          type: "Polygon" as const,
          coordinates: [[[117.0, 31.5], [117.5, 31.5], [117.5, 32.0], [117.0, 32.0], [117.0, 31.5]]],
        },
        bbox: { west: 117.0, south: 31.5, east: 117.5, north: 32.0 },
        crs: "EPSG:4326",
        display_name: "安徽测试区",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "default",
        default_output_root: "E:\\浏览器下载",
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
        if (failOnce) {
          failOnce = false;
          return {
            ok: false,
            error: "临时调度抖动，请重试",
            code: "V3_APPLICATION_TRANSIENT",
          };
        }
        const taskId = String(request.task_id);
        const createdAt = String(request.created_at);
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
            tasks: [
              {
                task_id: "prior-dem-task-with-bbox",
                batch_id: "dem-batch-prior",
                provider_id: "copernicus.dem",
                created_at: "2026-12-06T00:00:00Z",
                status: "completed",
                revision: 2,
                updated_at: "2026-12-06T00:01:00Z",
                selected_count: 1,
                delivery_requested_count: 1,
                delivery_rejected_count: 0,
                checked_count: 0,
                active_count: 0,
                paused_count: 0,
                queued_count: 0,
                completed_count: 1,
                failed_count: 0,
                skipped_count: 0,
                cancelled_count: 0,
                terminal_bytes: 1024,
                active_bytes: 0,
                other_bytes: 0,
                transferred_bytes: 1024,
                total_bytes: 1024,
                bytes_per_second: 0,
                transfer_active_millis: 100,
                network_bytes_received: 1024,
                source_total_bytes: 1024,
                reusable_verified_bytes: 0,
                reused_verified_bytes: 0,
                active_item: null,
                output_root: "E:\\浏览器下载",
                layout: "direct",
                operation: {
                  operation_id: "op-dem-prior",
                  kind: "dem_prepare",
                  phase: "complete",
                  region_id: "region-win",
                  approved_worker_operation: "copernicus_dem",
                  source_provider: "copernicus.dem",
                  input_path: null,
                  source_vertical_datum: null,
                  convert: null,
                  bbox: [117.0, 31.5, 117.5, 32.0],
                },
                actionable: true,
              },
              {
                task_id: taskId,
                batch_id: `nisar-direct-subset-${taskId}`,
                provider_id: "asf.nasa.earthdata",
                created_at: createdAt,
                status: "running",
                revision: 2,
                updated_at: "2026-12-06T00:02:01Z",
                selected_count: 2,
                delivery_requested_count: 2,
                delivery_rejected_count: 0,
                checked_count: 0,
                active_count: 1,
                paused_count: 0,
                queued_count: 1,
                completed_count: 0,
                failed_count: 0,
                skipped_count: 0,
                cancelled_count: 0,
                terminal_bytes: 0,
                active_bytes: 128,
                other_bytes: 0,
                transferred_bytes: 128,
                total_bytes: 2048,
                bytes_per_second: 128,
                transfer_active_millis: 100,
                network_bytes_received: 128,
                source_total_bytes: 2048,
                reusable_verified_bytes: 0,
                reused_verified_bytes: 0,
                active_item: { item_id: "scene-1", bytes_completed: 128, total_bytes: 1024 },
                output_root: String(request.output_root),
                layout: "direct",
                operation: null,
                actionable: true,
              },
            ],
          },
        };
      },
      openGeodataQuery: async () => ({
        ok: true,
        dataset: "nisar_products",
        count: 2,
        items: [
          {
            id: "NISAR_L1_PR_RSLC_WIN_01",
            title: "NISAR_L1_PR_RSLC_WIN_01",
            datetime: "2026-12-06T22:57:42Z",
            product_level: "RSLC",
            product_type: "NISAR_RSLC",
            release_tier: "validated",
            short_name: "NISAR_L1_RSLC_V1",
            collection_concept_id: "C3622236985-ASF",
            crid: "P05036",
            product_specification_version: "1.5.0",
            frequency_a_polarization: "VV+VH",
            frequency_b_polarization: "HH",
            href: "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_WIN_01.h5",
            size_bytes: 14_000_000_000,
            bbox: [117.0, 31.5, 117.5, 32.0],
          },
          {
            id: "NISAR_L1_PR_RSLC_WIN_02",
            title: "NISAR_L1_PR_RSLC_WIN_02",
            datetime: "2026-12-06T22:57:43Z",
            product_level: "RSLC",
            product_type: "NISAR_RSLC",
            release_tier: "validated",
            short_name: "NISAR_L1_RSLC_V1",
            collection_concept_id: "C3622236985-ASF",
            crid: "P05036",
            product_specification_version: "1.5.0",
            frequency_a_polarization: "VV+VH",
            frequency_b_polarization: "HH",
            href: "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_WIN_02.h5",
            size_bytes: 14_000_000_000,
            bbox: [117.0, 31.5, 117.5, 32.0],
          },
        ],
      }),
    } as unknown as typeof base.application,
  });

  const restoreScrollIntoView = stubScrollIntoView();
  let view: ReturnType<typeof render> | null = null;
  try {
    updateWorkbenchToolOptions({
      openGeodataOutputDir: "E:\\浏览器下载",
      nisarProductLevel: "RSLC",
      nisarReleaseTiers: ["validated"],
    });
    window.location.hash = "#/workbench";
    view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );
    const sourceSelect = await waitFor(() => {
      const select = view!.getByTestId("manual-workbench").querySelector(
        `select:has(option[value="${resourceId}"])`,
      ) as HTMLSelectElement | null;
      assert.ok(select);
      return select;
    });
    await act(async () => fireEvent.change(sourceSelect, { target: { value: resourceId } }));
    await waitFor(() => assert.ok(view!.container.textContent?.includes("安徽测试区")));
    const searchButton = await waitFor(() => {
      const btn = view!.getByTestId("btn-start-search") as HTMLButtonElement;
      assert.equal(btn.disabled, false);
      return btn;
    });
    await act(async () => fireEvent.click(searchButton));
    await waitFor(() => {
      const rows = [
        view!.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_WIN_01"]'),
        view!.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_WIN_02"]'),
      ];
      assert.ok(rows[0] && rows[1]);
      for (const row of rows) {
        fireEvent.click(row!.querySelector('button[aria-label="勾选"]')!);
      }
    });
    const subsetButton = await waitFor(() => {
      const btn = Array.from(view!.container.querySelectorAll("button")).find((candidate) =>
        candidate.textContent?.includes("AOI 裁剪下载"),
      );
      assert.ok(btn);
      return btn;
    });
    await act(async () => fireEvent.click(subsetButton));
    const modal = await waitFor(() => view!.getByTestId("nisar-multilevel-subset-modal"));
    const submitBtn = view.getByTestId("nisar-multilevel-submit-btn");

    // First attempt triggers transient failure cleanly; modal stays open without false not-schedulable message.
    await act(async () => fireEvent.click(submitBtn));
    await waitFor(() => {
      assert.ok(modal.textContent?.includes("临时调度抖动，请重试"));
    });
    assert.doesNotMatch(modal.textContent ?? "", /NISAR 裁剪任务尚未进入可调度状态/);

    // Retry must reuse the exact same task_id and created_at, handle DEM operation.bbox + Windows path + running state, and close modal cleanly.
    await act(async () => fireEvent.click(submitBtn));
    await waitFor(() => {
      assert.equal(view!.queryByTestId("nisar-multilevel-subset-modal"), null);
    });
    assert.equal(subsetRequests.length, 2);
    assert.equal(subsetRequests[0]!.task_id, subsetRequests[1]!.task_id);
    assert.equal(subsetRequests[0]!.created_at, subsetRequests[1]!.created_at);
    assert.equal(subsetRequests[1]!.output_root, "E:\\浏览器下载");
    assert.doesNotMatch(view.container.textContent ?? "", /NISAR 裁剪任务尚未进入可调度状态/);
  } finally {
    view?.unmount();
    cleanup();
    clearTestDesktopShellBridge();
    window.location.hash = "";
    restoreScrollIntoView();
  }
});

for (const scenario of ["edit_and_resubmit", "close_modal"] as const) {
  test(`batch-mode NISAR RSLC cancels confirmed paused retry task on ${scenario} after start failure`, async () => {
    cleanup();
    setCurrentLocale("zh-CN");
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
    const batchId = "nisar-batch-abandon-test";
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

    const callLog: string[] = [];
    const confirmedTaskIds: string[] = [];
    const cancelCalls: Array<{ taskId: string; revision: number; action: string }> = [];
    let overviewTasks: Array<Record<string, unknown>> = [];
    let failFirstStart = true;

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
          display_name: "Abandon Test AOI",
        }),
        getSarDownloadPolicySettings: async () => ({
          mode: "default",
          default_output_root: "/opt/eostage_test/nisar_out",
          max_concurrent_items: 2,
          include_orbit_by_default: false,
          include_dem_by_default: false,
          include_gacos_by_default: false,
        }) as never,
        prepareNisarSubsetBatchV2: async (request: Record<string, unknown>) => {
          callLog.push("prepare");
          return {
            ok: true,
            prepared: {
              source_batch_id: String(request.source_batch_id),
              workbench_revision: Number(request.expected_workbench_revision),
              intents: [
                {
                  source_item_id: "PROVIDER::asf.nasa.earthdata::COLLECTION::C2853145197-ASF::ITEM::G9900000001-ASF",
                  intent: { canonical_intent_sha256: "abc" },
                },
              ],
            },
          };
        },
        confirmNisarSubsetBatchTaskV2: async (request: Record<string, unknown>) => {
          const taskId = String(request.task_id);
          callLog.push(`confirm:${taskId}`);
          confirmedTaskIds.push(taskId);
          overviewTasks = [buildPausedNisarTaskSummary(taskId, String(request.output_root), 1)];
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
              tasks: overviewTasks,
            },
          };
        },
        startNewlyConfirmedTask: async (taskId: string) => {
          callLog.push(`start:${taskId}`);
          if (failFirstStart) {
            failFirstStart = false;
            return {
              ok: false,
              error: "磁盘预检失败，请修改目录或重试",
              code: "V3_APPLICATION_INVALID_REQUEST",
            };
          }
          overviewTasks = [{
            ...buildPausedNisarTaskSummary(taskId, "/opt/eostage_test/nisar_out_2", 2),
            status: "running",
            active_count: 1,
            paused_count: 0,
          }];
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
              tasks: overviewTasks,
            },
          };
        },
        unified: {
          ...base.application.unified,
          listSources: async () => [source],
          sourceViews: async () => [
            {
              resource_id: resourceId,
              batch_id: batchId,
              revision: 2,
              item_count: 1,
              searched_at: "2026-12-06T22:57:43Z",
              pending_request_id: null,
              last_error: null,
            },
          ],
          batchPage: async (reqBatchId: string, revision: number, page: number, pageSize: number) => ({
            batch_id: reqBatchId,
            revision,
            page,
            page_size: pageSize,
            total_count: 1,
            loaded_count: 1,
            state: "complete" as const,
            items: [buildBatchNisarStoreItem()],
            rows: [],
          }),
          taskOverview: async () => ({
            queue: overviewTasks,
            history_page: { items: [], page_size: 20, has_more: false, next_cursor: null },
          }),
          taskAction: async (taskId: string, revision: number, action: string) => {
            callLog.push(`action:${action}:${taskId}:${revision}`);
            cancelCalls.push({ taskId, revision, action });
            overviewTasks = overviewTasks.map((task) =>
              task.task_id === taskId ? { ...task, status: "cancelled", revision: revision + 1, paused_count: 0, cancelled_count: 1 } : task,
            );
            return { task_id: taskId, revision: revision + 1, status: "cancelled", created: false, warning: null };
          },
        },
      } as unknown as typeof base.application,
    });

    const restoreScrollIntoView = stubScrollIntoView();
    let view: ReturnType<typeof render> | null = null;
    try {
      updateWorkbenchToolOptions({
        openGeodataOutputDir: "/opt/eostage_test/nisar_out",
        nisarProductLevel: "RSLC",
        nisarReleaseTiers: ["validated"],
      });
      window.location.hash = "#/workbench";
      view = render(
        <I18nProvider>
          <DesktopWorkbench dark={false} onToggleDark={() => {}} />
        </I18nProvider>,
      );
      const sourceSelect = await waitFor(() => {
        const select = view!.getByTestId("manual-workbench").querySelector(
          `select:has(option[value="${resourceId}"])`,
        ) as HTMLSelectElement | null;
        assert.ok(select);
        return select;
      });
      await act(async () => fireEvent.change(sourceSelect, { target: { value: resourceId } }));
      const row = await waitFor(() => {
        const el = view!.container.querySelector('[data-scene-id="PROVIDER::asf.nasa.earthdata::COLLECTION::C2853145197-ASF::ITEM::G9900000001-ASF"]');
        assert.ok(el);
        return el;
      });
      await act(async () => fireEvent.click(row.querySelector('button[aria-label="勾选"]')!));
      const subsetButton = await waitFor(() => {
        const btn = Array.from(view!.container.querySelectorAll("button")).find((candidate) =>
          candidate.textContent?.includes("AOI 裁剪下载"),
        ) as HTMLButtonElement | undefined;
        assert.ok(btn);
        assert.equal(btn.disabled, false);
        return btn;
      });
      await act(async () => fireEvent.click(subsetButton));
      const modal = await waitFor(() => view!.getByTestId("nisar-multilevel-subset-modal"));

      // First submit: confirm succeeds (creating paused task T1 at revision 1), start fails.
      await act(async () => fireEvent.click(view!.getByTestId("nisar-multilevel-submit-btn")));
      await waitFor(() => {
        assert.ok(modal.textContent?.includes("磁盘预检失败"));
      });
      assert.equal(confirmedTaskIds.length, 1);
      const firstTaskId = confirmedTaskIds[0]!;
      assert.equal(cancelCalls.length, 0);

      if (scenario === "edit_and_resubmit") {
        // Edit outputDir and resubmit: T1 MUST be cancelled at revision 1 before T2 is confirmed.
        const outInput = view!.getByTestId("nisar-multilevel-output-input") as HTMLInputElement;
        await act(async () => fireEvent.change(outInput, { target: { value: "/opt/eostage_test/nisar_out_2" } }));
        await act(async () => fireEvent.click(view!.getByTestId("nisar-multilevel-submit-btn")));
        await waitFor(() => {
          assert.equal(view!.queryByTestId("nisar-multilevel-subset-modal"), null);
        });
        assert.equal(confirmedTaskIds.length, 2);
        const secondTaskId = confirmedTaskIds[1]!;
        assert.notEqual(secondTaskId, firstTaskId);
        assert.deepEqual(cancelCalls, [{ taskId: firstTaskId, revision: 1, action: "cancel" }]);
        const cancelIdx = callLog.indexOf(`action:cancel:${firstTaskId}:1`);
        const secondConfirmIdx = callLog.indexOf(`confirm:${secondTaskId}`);
        assert.ok(cancelIdx > -1 && secondConfirmIdx > cancelIdx, `expected cancel before second confirm, got ${callLog.join(" -> ")}`);
      } else {
        // Close modal: T1 MUST be cancelled at revision 1 and surfaced clearly.
        await act(async () => fireEvent.click(view!.getByTestId("nisar-multilevel-close-btn")));
        await waitFor(() => {
          assert.equal(view!.queryByTestId("nisar-multilevel-subset-modal"), null);
        });
        await waitFor(() => {
          assert.deepEqual(cancelCalls, [{ taskId: firstTaskId, revision: 1, action: "cancel" }]);
          assert.ok((view!.container.textContent ?? "").includes("已取消未启动的 NISAR AOI 裁剪任务"));
        });
      }
    } finally {
      view?.unmount();
      cleanup();
      clearTestDesktopShellBridge();
      window.localStorage.clear();
      window.location.hash = "";
      restoreScrollIntoView();
    }
  });
}

for (const scenario of ["edit_and_resubmit", "close_modal"] as const) {
  test(`direct-scene NISAR RSLC cancels persisted paused task on ${scenario} when createNisarSubsetTaskFromScenesV2 fails after persisting`, async () => {
    cleanup();
    setCurrentLocale("zh-CN");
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

    const callLog: string[] = [];
    const submittedTaskIds: string[] = [];
    const cancelCalls: Array<{ taskId: string; revision: number; action: string }> = [];
    let overviewTasks: Array<Record<string, unknown>> = [];
    let failFirstStart = true;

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
          display_name: "Direct Abandon AOI",
        }),
        getSarDownloadPolicySettings: async () => ({
          mode: "default",
          default_output_root: "/opt/eostage_test/nisar_out",
          max_concurrent_items: 2,
          include_orbit_by_default: false,
          include_dem_by_default: false,
          include_gacos_by_default: false,
        }) as never,
        createNisarSubsetTaskFromScenesV2: async (request: Record<string, unknown>) => {
          const taskId = String(request.task_id);
          callLog.push(`create:${taskId}`);
          submittedTaskIds.push(taskId);
          if (failFirstStart) {
            failFirstStart = false;
            // Mirrors nisar_subset_scenes.rs:685-702: paused task persisted before start fails.
            overviewTasks = [buildPausedNisarTaskSummary(taskId, String(request.output_root), 1)];
            return {
              ok: false,
              error: "磁盘预检失败，请修改目录或重试",
              code: "V3_APPLICATION_INVALID_REQUEST",
            };
          }
          overviewTasks = [{
            ...buildPausedNisarTaskSummary(taskId, String(request.output_root), 2),
            status: "running",
            active_count: 1,
            paused_count: 0,
          }];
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
              tasks: overviewTasks,
            },
          };
        },
        openGeodataQuery: async () => ({
          ok: true,
          dataset: "nisar_products",
          count: 1,
          items: [
            {
              id: "NISAR_L1_PR_RSLC_DIRECT_ABANDON_01",
              title: "NISAR_L1_PR_RSLC_DIRECT_ABANDON_01",
              datetime: "2026-12-06T22:57:43Z",
              product_level: "RSLC",
              product_type: "NISAR_RSLC",
              release_tier: "validated",
              short_name: "NISAR_L1_RSLC_V1",
              collection_concept_id: "C3622236985-ASF",
              crid: "P05036",
              product_specification_version: "1.6.0",
              frequency_a_polarization: "VV+VH",
              href: "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_DIRECT_ABANDON_01.h5",
              size_bytes: 26_000_000_000,
              bbox: [117.1, 31.7, 117.3, 31.9],
            },
          ],
        }),
        unified: {
          ...base.application.unified,
          listSources: async () => [source],
          sourceViews: async () => [],
          taskOverview: async () => ({
            queue: overviewTasks,
            history_page: { items: [], page_size: 20, has_more: false, next_cursor: null },
          }),
          taskAction: async (taskId: string, revision: number, action: string) => {
            callLog.push(`action:${action}:${taskId}:${revision}`);
            cancelCalls.push({ taskId, revision, action });
            overviewTasks = overviewTasks.map((task) =>
              task.task_id === taskId ? { ...task, status: "cancelled", revision: revision + 1, paused_count: 0, cancelled_count: 1 } : task,
            );
            return { task_id: taskId, revision: revision + 1, status: "cancelled", created: false, warning: null };
          },
        },
      } as unknown as typeof base.application,
    });

    const restoreScrollIntoView = stubScrollIntoView();
    let view: ReturnType<typeof render> | null = null;
    try {
      updateWorkbenchToolOptions({
        openGeodataOutputDir: "/opt/eostage_test/nisar_out",
        nisarProductLevel: "RSLC",
        nisarReleaseTiers: ["validated"],
      });
      window.location.hash = "#/workbench";
      view = render(
        <I18nProvider>
          <DesktopWorkbench dark={false} onToggleDark={() => {}} />
        </I18nProvider>,
      );
      const sourceSelect = await waitFor(() => {
        const select = view!.getByTestId("manual-workbench").querySelector(
          `select:has(option[value="${resourceId}"])`,
        ) as HTMLSelectElement | null;
        assert.ok(select);
        return select;
      });
      await act(async () => fireEvent.change(sourceSelect, { target: { value: resourceId } }));
      await waitFor(() => assert.ok(view!.container.textContent?.includes("Direct Abandon AOI")));
      const searchButton = await waitFor(() => {
        const btn = view!.getByTestId("btn-start-search") as HTMLButtonElement;
        assert.equal(btn.disabled, false);
        return btn;
      });
      await act(async () => fireEvent.click(searchButton));
      const row = await waitFor(() => {
        const el = view!.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_DIRECT_ABANDON_01"]');
        assert.ok(el);
        return el;
      });
      await act(async () => fireEvent.click(row.querySelector('button[aria-label="勾选"]')!));
      const subsetButton = await waitFor(() => {
        const btn = Array.from(view!.container.querySelectorAll("button")).find((candidate) =>
          candidate.textContent?.includes("AOI 裁剪下载"),
        ) as HTMLButtonElement | undefined;
        assert.ok(btn);
        assert.equal(btn.disabled, false);
        return btn;
      });
      await act(async () => fireEvent.click(subsetButton));
      const modal = await waitFor(() => view!.getByTestId("nisar-multilevel-subset-modal"));

      // First submit: direct-scene persists paused task T1 then fails start.
      await act(async () => fireEvent.click(view!.getByTestId("nisar-multilevel-submit-btn")));
      await waitFor(() => {
        assert.ok(modal.textContent?.includes("磁盘预检失败"));
      });
      assert.equal(submittedTaskIds.length, 1);
      const firstTaskId = submittedTaskIds[0]!;
      assert.equal(cancelCalls.length, 0);

      if (scenario === "edit_and_resubmit") {
        const outInput = view!.getByTestId("nisar-multilevel-output-input") as HTMLInputElement;
        await act(async () => fireEvent.change(outInput, { target: { value: "/opt/eostage_test/nisar_out_2" } }));
        await act(async () => fireEvent.click(view!.getByTestId("nisar-multilevel-submit-btn")));
        await waitFor(() => {
          assert.equal(view!.queryByTestId("nisar-multilevel-subset-modal"), null);
        });
        assert.equal(submittedTaskIds.length, 2);
        const secondTaskId = submittedTaskIds[1]!;
        assert.notEqual(secondTaskId, firstTaskId);
        assert.deepEqual(cancelCalls, [{ taskId: firstTaskId, revision: 1, action: "cancel" }]);
        const cancelIdx = callLog.indexOf(`action:cancel:${firstTaskId}:1`);
        const secondCreateIdx = callLog.indexOf(`create:${secondTaskId}`);
        assert.ok(cancelIdx > -1 && secondCreateIdx > cancelIdx, `expected cancel before second create, got ${callLog.join(" -> ")}`);
      } else {
        await act(async () => fireEvent.click(view!.getByTestId("nisar-multilevel-close-btn")));
        await waitFor(() => {
          assert.equal(view!.queryByTestId("nisar-multilevel-subset-modal"), null);
        });
        await waitFor(() => {
          assert.deepEqual(cancelCalls, [{ taskId: firstTaskId, revision: 1, action: "cancel" }]);
          assert.ok((view!.container.textContent ?? "").includes("已取消未启动的 NISAR AOI 裁剪任务"));
        });
      }
    } finally {
      view?.unmount();
      cleanup();
      clearTestDesktopShellBridge();
      window.localStorage.clear();
      window.location.hash = "";
      restoreScrollIntoView();
    }
  });
}

for (const terminalStatus of ["completed", "failed"] as const) {
  test(`batch-mode NISAR RSLC retry reconciles already-${terminalStatus} task via fresh overview without calling startNewlyConfirmedTask again`, async () => {
    cleanup();
    setCurrentLocale("zh-CN");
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
    const batchId = `nisar-batch-terminal-retry-${terminalStatus}`;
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

    const callLog: string[] = [];
    const confirmedTaskIds: string[] = [];
    const startedTaskIds: string[] = [];
    let overviewTasks: Array<Record<string, unknown>> = [];
    let firstStart = true;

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
          display_name: "Terminal Retry AOI",
        }),
        getSarDownloadPolicySettings: async () => ({
          mode: "default",
          default_output_root: "/opt/eostage_test/nisar_out",
          max_concurrent_items: 2,
          include_orbit_by_default: false,
          include_dem_by_default: false,
          include_gacos_by_default: false,
        }) as never,
        prepareNisarSubsetBatchV2: async (request: Record<string, unknown>) => ({
          ok: true,
          prepared: {
            source_batch_id: String(request.source_batch_id),
            workbench_revision: Number(request.expected_workbench_revision),
            intents: [
              {
                source_item_id: "PROVIDER::asf.nasa.earthdata::COLLECTION::C2853145197-ASF::ITEM::G9900000001-ASF",
                intent: { canonical_intent_sha256: "abc" },
              },
            ],
          },
        }),
        confirmNisarSubsetBatchTaskV2: async (request: Record<string, unknown>) => {
          const taskId = String(request.task_id);
          callLog.push(`confirm:${taskId}`);
          confirmedTaskIds.push(taskId);
          overviewTasks = [buildPausedNisarTaskSummary(taskId, String(request.output_root), 1)];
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
              tasks: overviewTasks,
            },
          };
        },
        startNewlyConfirmedTask: async (taskId: string) => {
          callLog.push(`start:${taskId}`);
          startedTaskIds.push(taskId);
          if (firstStart) {
            firstStart = false;
            // Start succeeded server-side and moved straight to terminal state before IPC failed.
            overviewTasks = [{
              ...buildPausedNisarTaskSummary(taskId, "/opt/eostage_test/nisar_out", 3),
              status: terminalStatus,
              active_count: 0,
              paused_count: 0,
              completed_count: terminalStatus === "completed" ? 1 : 0,
              failed_count: terminalStatus === "failed" ? 1 : 0,
            }];
            return {
              ok: false,
              error: "响应丢失，请重试",
              code: "IPC_RESPONSE_LOST",
            };
          }
          // A second start call must never happen; mirror backend rejection if it did.
          return {
            ok: false,
            error: "task is not the exact newly confirmed NISAR subset task",
            code: "V3_APPLICATION_INVALID_REQUEST",
          };
        },
        unified: {
          ...base.application.unified,
          listSources: async () => [source],
          sourceViews: async () => [
            {
              resource_id: resourceId,
              batch_id: batchId,
              revision: 2,
              item_count: 1,
              searched_at: "2026-12-06T22:57:43Z",
              pending_request_id: null,
              last_error: null,
            },
          ],
          batchPage: async (reqBatchId: string, revision: number, page: number, pageSize: number) => ({
            batch_id: reqBatchId,
            revision,
            page,
            page_size: pageSize,
            total_count: 1,
            loaded_count: 1,
            state: "complete" as const,
            items: [buildBatchNisarStoreItem()],
            rows: [],
          }),
          taskOverview: async () => ({
            queue: terminalStatus === "failed" ? overviewTasks : [],
            history_page: {
              items:
                terminalStatus === "completed"
                  ? overviewTasks.map((task) => ({ ...task, archived_at: "2026-12-06T22:58:00Z" }))
                  : [],
              page_size: 20,
              has_more: false,
              next_cursor: null,
            },
          }),
        },
      } as unknown as typeof base.application,
    });

    const restoreScrollIntoView = stubScrollIntoView();
    let view: ReturnType<typeof render> | null = null;
    try {
      updateWorkbenchToolOptions({
        openGeodataOutputDir: "/opt/eostage_test/nisar_out",
        nisarProductLevel: "RSLC",
        nisarReleaseTiers: ["validated"],
      });
      window.location.hash = "#/workbench";
      view = render(
        <I18nProvider>
          <DesktopWorkbench dark={false} onToggleDark={() => {}} />
        </I18nProvider>,
      );
      const sourceSelect = await waitFor(() => {
        const select = view!.getByTestId("manual-workbench").querySelector(
          `select:has(option[value="${resourceId}"])`,
        ) as HTMLSelectElement | null;
        assert.ok(select);
        return select;
      });
      await act(async () => fireEvent.change(sourceSelect, { target: { value: resourceId } }));
      const row = await waitFor(() => {
        const el = view!.container.querySelector('[data-scene-id="PROVIDER::asf.nasa.earthdata::COLLECTION::C2853145197-ASF::ITEM::G9900000001-ASF"]');
        assert.ok(el);
        return el;
      });
      await act(async () => fireEvent.click(row.querySelector('button[aria-label="勾选"]')!));
      const subsetButton = await waitFor(() => {
        const btn = Array.from(view!.container.querySelectorAll("button")).find((candidate) =>
          candidate.textContent?.includes("AOI 裁剪下载"),
        ) as HTMLButtonElement | undefined;
        assert.ok(btn);
        assert.equal(btn.disabled, false);
        return btn;
      });
      await act(async () => fireEvent.click(subsetButton));
      const modal = await waitFor(() => view!.getByTestId("nisar-multilevel-subset-modal"));

      // First submit: confirm succeeds, start transitions task to terminal state then response fails.
      await act(async () => fireEvent.click(view!.getByTestId("nisar-multilevel-submit-btn")));
      await waitFor(() => {
        assert.ok(modal.textContent?.includes("响应丢失"));
      });
      assert.equal(confirmedTaskIds.length, 1);
      assert.equal(startedTaskIds.length, 1);

      // Retry submit: must reconcile via fresh overview and finish cleanly without restarting.
      await act(async () => fireEvent.click(view!.getByTestId("nisar-multilevel-submit-btn")));
      await waitFor(() => {
        assert.equal(view!.queryByTestId("nisar-multilevel-subset-modal"), null);
      });
      assert.equal(confirmedTaskIds.length, 1);
      assert.equal(startedTaskIds.length, 1);
      const expectedNotice =
        terminalStatus === "completed"
          ? "NISAR AOI 裁剪任务已创建并进入下载队列。"
          : "NISAR AOI 裁剪任务已创建，请在下载中心查看当前状态。";
      await waitFor(() => {
        assert.ok((view!.container.textContent ?? "").includes(expectedNotice));
      });
    } finally {
      view?.unmount();
      cleanup();
      clearTestDesktopShellBridge();
      window.localStorage.clear();
      window.location.hash = "";
      restoreScrollIntoView();
    }
  });
}

test("route switch during in-flight NISAR directory hydration prevents stale modal reopen", async () => {
  cleanup();
  setCurrentLocale("zh-CN");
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
  const batchId = "nisar-batch-route-race";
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

  let resolveDirHydration: ((val: string | null) => void) | null = null;
  let dirHydrationCalls = 0;
  let blockDirHydration = false;

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      desktopLastDownloadDirGet: () => {
        if (!blockDirHydration) {
          return Promise.resolve("/opt/eostage_test/nisar_out");
        }
        dirHydrationCalls += 1;
        return new Promise<string | null>((resolve) => {
          resolveDirHydration = resolve;
        });
      },
      getWorkingAoi: async () => ({
        source_kind: "drawn" as const,
        geometry: {
          type: "Polygon" as const,
          coordinates: [[[117.1, 31.7], [117.3, 31.7], [117.3, 31.9], [117.1, 31.9], [117.1, 31.7]]],
        },
        bbox: { west: 117.1, south: 31.7, east: 117.3, north: 31.9 },
        crs: "EPSG:4326",
        display_name: "Route Race AOI",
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
        sourceViews: async () => [
          {
            resource_id: resourceId,
            batch_id: batchId,
            revision: 2,
            item_count: 1,
            searched_at: "2026-12-06T22:57:43Z",
            pending_request_id: null,
            last_error: null,
          },
        ],
        batchPage: async (reqBatchId: string, revision: number, page: number, pageSize: number) => ({
          batch_id: reqBatchId,
          revision,
          page,
          page_size: pageSize,
          total_count: 1,
          loaded_count: 1,
          state: "complete" as const,
          items: [buildBatchNisarStoreItem()],
          rows: [],
        }),
        taskOverview: async () => ({
          queue: [],
          history_page: { items: [], page_size: 20, has_more: false, next_cursor: null },
        }),
      },
    } as unknown as typeof base.application,
  });

  const restoreScrollIntoView = stubScrollIntoView();
  let view: ReturnType<typeof render> | null = null;
  try {
    updateWorkbenchToolOptions({
      openGeodataOutputDir: "/opt/eostage_test/nisar_out",
      nisarProductLevel: "RSLC",
      nisarReleaseTiers: ["validated"],
    });
    window.location.hash = "#/workbench";
    view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );
    const sourceSelect = await waitFor(() => {
      const select = view!.getByTestId("manual-workbench").querySelector(
        `select:has(option[value="${resourceId}"])`,
      ) as HTMLSelectElement | null;
      assert.ok(select);
      return select;
    });
    await act(async () => fireEvent.change(sourceSelect, { target: { value: resourceId } }));
    const row = await waitFor(() => {
      const el = view!.container.querySelector('[data-scene-id="PROVIDER::asf.nasa.earthdata::COLLECTION::C2853145197-ASF::ITEM::G9900000001-ASF"]');
      assert.ok(el);
      return el;
    });
    await act(async () => fireEvent.click(row.querySelector('button[aria-label="勾选"]')!));
    const subsetButton = await waitFor(() => {
      const btn = Array.from(view!.container.querySelectorAll("button")).find((candidate) =>
        candidate.textContent?.includes("AOI 裁剪下载"),
      ) as HTMLButtonElement | undefined;
      assert.ok(btn);
      assert.equal(btn.disabled, false);
      return btn;
    });

    // Click AOI subset while desktopLastDownloadDirGet stays pending
    blockDirHydration = true;
    await act(async () => {
      fireEvent.click(subsetButton);
    });
    await waitFor(() => {
      assert.ok(dirHydrationCalls >= 1);
      assert.ok(resolveDirHydration !== null);
    });
    assert.equal(view!.queryByTestId("nisar-multilevel-subset-modal"), null);

    // Switch route to #/downloads BEFORE directory hydration resolves
    await act(async () => {
      fireEvent.click(view!.getByTestId("rail-nav-downloads"));
    });

    // Now resolve the stale hydration promise
    await act(async () => {
      resolveDirHydration!("/opt/eostage_test/nisar_out");
      await new Promise((r) => setTimeout(r, 25));
    });

    // The stale handler must NOT reopen the unconfirmed NISAR modal on the new route
    assert.equal(view!.queryByTestId("nisar-multilevel-subset-modal"), null);
  } finally {
    view?.unmount();
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
    restoreScrollIntoView();
  }
});
