import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "@/test-utils/render-harness";
import { createAccountSettingsFixture } from "@/test-utils/account-settings-fixture";
import { clearTestDesktopShellBridge, registerTestDesktopShellBridge } from "@/lib/desktopShellBridge";
import { SubsetCornerBadge } from "./SubsetScissorsIcon";
import { DownloadTaskRow } from "./DownloadTaskRow";
import {
  DesktopBhoonidhiAccountPanel,
  DesktopCdseAccountPanel,
  DesktopEarthdataAccountPanel,
  DesktopUsgsAccountPanel,
} from "./DesktopAccountPanels";
import type { ApplicationTask } from "@/shell/api/types";

const hooks = registerHooks({
  load(url, context, nextLoad) {
    if (url.endsWith("/AccountsSettingsTab.tsx")) {
      const source = `const import_meta = { env: { DEV: false } };\n${readFileSync(fileURLToPath(url), "utf8").replaceAll("import.meta.env", "import_meta.env")}`;
      return {
        format: "module",
        shortCircuit: true,
        source: transformSync(source, { loader: "tsx", format: "esm" }).code,
      };
    }
    return nextLoad(url, context);
  },
});
const { AccountsSettingsTab } = await import("@/shell/components/settings/AccountsSettingsTab");
hooks.deregister();

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
});

test("AccountsSettingsTab unifies registration/token/key portal arrows as semantic links next to channel titles (except GACOS)", async () => {
  const fixture = createAccountSettingsFixture();
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(
    <AccountsSettingsTab
      cdsePanel={<DesktopCdseAccountPanel />}
      earthdataPanel={<DesktopEarthdataAccountPanel />}
      bhoonidhiPanel={<DesktopBhoonidhiAccountPanel />}
      usgsPanel={<DesktopUsgsAccountPanel />}
    />,
  );

  // Every card header has a semantic <a> portal link (with svg arrow) and transparent background
  for (const target of [
    "cdse",
    "earthdata",
    "bhoonidhi",
    "usgs_m2m",
    "gacos",
    "mpc",
    "opentopography",
    "gee",
    "tianditu",
  ]) {
    const link = view.getByTestId(`account-portal-link-${target}`);
    assert.equal(link.tagName, "A", `Expected anchor hyperlink on ${target}`);
    assert.ok((link.getAttribute("href") || "").startsWith("http"), `Expected http/https href on ${target}`);
    assert.ok(link.className.includes("bg-transparent"), `Expected bg-transparent on ${target}`);
    assert.ok(!link.className.includes("bg-sp-accent"), `Must not use blue fill on ${target}`);
    assert.ok(link.querySelector("svg"), `Header link ${target} should keep arrow icon`);
  }

  // Expand USGS, Earthdata, OpenTopography, GEE, and Tianditu cards inside AccountsSettingsTab
  const usgsCard = view.container.querySelector("#account-card-usgs_m2m") as HTMLElement;
  fireEvent.click(usgsCard.querySelector("button.cred-action-btn") as HTMLButtonElement);

  const earthdataCard = view.container.querySelector("#account-card-earthdata") as HTMLElement;
  fireEvent.click(earthdataCard.querySelector("button.cred-action-btn") as HTMLButtonElement);

  const otgCard = view.container.querySelector("#account-card-opentopography") as HTMLElement;
  fireEvent.click(otgCard.querySelector("button.cred-action-btn") as HTMLButtonElement);

  fireEvent.click(view.getByTestId("gee-account-expand-btn"));
  fireEvent.click(view.getByTestId("tianditu-account-expand-btn"));

  // Secondary inline registration/token/key links must not duplicate inside expanded forms
  for (const removedInnerTarget of [
    "usgs_token",
    "earthdata_token",
    "opentopography_key",
    "gee_project_id",
    "gee_service_account",
    "gee_oauth_token",
  ]) {
    assert.equal(
      view.queryByTestId(`account-portal-link-${removedInnerTarget}`),
      null,
      `Expected secondary inline link ${removedInnerTarget} to be unified into the header arrow`,
    );
  }
  const tiandituCard = view.container.querySelector("#account-card-tianditu") as HTMLElement;
  assert.equal(tiandituCard.querySelectorAll("a").length, 1, "Tianditu card should only render its unified header hyperlink");

  // Header arrows click-through to each channel's registration / token / API key destination (GACOS remains homepage)
  fireEvent.click(view.getByTestId("account-portal-link-usgs_m2m"));
  fireEvent.click(view.getByTestId("account-portal-link-earthdata"));
  fireEvent.click(view.getByTestId("account-portal-link-opentopography"));
  fireEvent.click(view.getByTestId("account-portal-link-gee"));
  fireEvent.click(view.getByTestId("account-portal-link-tianditu"));
  fireEvent.click(view.getByTestId("account-portal-link-gacos"));

  await waitFor(() => {
    assert.deepEqual(fixture.state.opened, [
      "https://ers.cr.usgs.gov/profile",
      "https://urs.earthdata.nasa.gov/profile",
      "https://portal.opentopography.org/requestService?service=api",
      "https://console.cloud.google.com/earth-engine/configuration",
      "https://console.tianditu.gov.cn/api/key",
      "http://www.gacos.net/",
    ]);
  });
});

test("SubsetCornerBadge and DownloadTaskRow subset scissors indicator use icon-only transparent styling without bordered pill or internal domain badge", () => {
  const subsetTask: ApplicationTask = {
    task_id: "task-nisar-subset-1",
    revision: 1,
    category: "scene_download",
    task_type: "nisar_subset",
    dataset: "NISAR",
    name: "NISAR L-band RSLC 子集下载",
    status: "running",
    done_bytes: 1024,
    total_bytes: 4096,
    scene_items: [],
  };

  const view = render(
    <div>
      <SubsetCornerBadge testId="catalog-scissors-badge" />
      <DownloadTaskRow task={subsetTask} />
    </div>,
  );

  const catalogBadge = view.getByTestId("catalog-scissors-badge");
  assert.ok(catalogBadge.className.includes("bg-transparent"));
  assert.ok(!catalogBadge.className.includes("bg-sp-accent"));
  assert.ok(!catalogBadge.className.includes("text-white"));

  assert.equal(view.queryByTestId("task-domain-badge"), null);
  assert.equal(view.container.textContent?.includes("雷达影像"), false);

  const taskBadge = view.getByTestId("subset-scissors-badge");
  assert.ok(taskBadge.className.includes("bg-transparent"));
  assert.ok(taskBadge.className.includes("border-0"));
  assert.ok(taskBadge.className.includes("p-0"));
  assert.ok(!taskBadge.className.includes("border-sp-line"));
  assert.ok(!taskBadge.className.includes("bg-sp-accent"));
  assert.ok(!taskBadge.className.includes("text-white"));
  assert.equal(taskBadge.textContent, "");
  assert.equal(taskBadge.getAttribute("aria-label"), "字节区间裁剪");
  assert.equal(taskBadge.getAttribute("title"), "字节区间裁剪");
  assert.ok(taskBadge.querySelector("svg") !== null);
});

test("DownloadTaskRow renders icon-only cross-frame stitch badge alongside scissors when cropped, solo when uncropped, and keeps titles clean", async () => {
  const fixture = createAccountSettingsFixture();
  registerTestDesktopShellBridge({
    ...fixture.bridge,
    kind: "tauri",
    application: {
      ...fixture.bridge.application,
      taskEventPage: async (req: { task_id: string; expected_revision: number; page_size: number }) => ({
        ok: true,
        page: {
          task_id: req.task_id,
          revision: req.expected_revision,
          page_size: req.page_size,
          has_more: false,
          next_before_sequence: null,
          items: [],
        },
      }),
    } as never,
  });
  try {
    const croppedMosaicTask: ApplicationTask = {
      task_id: "task-nisar-mosaic-cropped",
      revision: 1,
      category: "scene_download",
      task_type: "nisar_subset",
      dataset: "NISAR",
      name: "NISAR",
      status: "completed",
      done_bytes: 2048,
      total_bytes: 2048,
      scene_items: [
        {
          item_id: "item-1",
          scene_id: "NISAR_L2_PR_GSLC_037_163_D_F073-074_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001_MOSAIC_SUBSET.h5",
          status: "completed",
          done_bytes: 2048,
          total_bytes: 2048,
          metadata: {
            mosaic_adjacent_frames: true,
          },
        },
      ],
    };
    const uncroppedConcatTask: ApplicationTask = {
      task_id: "task-nisar-concat-full",
      revision: 1,
      category: "scene_download",
      task_type: "nisar_full_scene",
      dataset: "NISAR",
      name: "NISAR",
      status: "completed",
      done_bytes: 4096,
      total_bytes: 4096,
      scene_items: [
        {
          item_id: "item-2",
          scene_id: "NISAR_L1_PR_RSLC_037_112_A_F016-017_4005_DHDH_A_20261206T225743_P05036_N_P_J_001_CONCAT.h5",
          status: "completed",
          done_bytes: 4096,
          total_bytes: 4096,
          metadata: {
            concat_adjacent_rslc_frames: true,
          },
        },
      ],
    };
    const plainFullTask: ApplicationTask = {
      task_id: "task-nisar-plain-full",
      revision: 1,
      category: "scene_download",
      task_type: "nisar_full_scene",
      dataset: "NISAR",
      name: "NISAR",
      status: "completed",
      done_bytes: 4096,
      total_bytes: 4096,
      scene_items: [
        {
          item_id: "item-3",
          scene_id: "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743_P05036_N_P_J_001.h5",
          status: "completed",
          done_bytes: 4096,
          total_bytes: 4096,
        },
      ],
    };

    const view = render(
      <div>
        <DownloadTaskRow task={croppedMosaicTask} />
        <DownloadTaskRow task={uncroppedConcatTask} />
        <DownloadTaskRow task={plainFullTask} />
      </div>,
    );

    const mosaicRow = view.container.querySelector('[data-task-id="task-nisar-mosaic-cropped"]') as HTMLElement;
    assert.ok(mosaicRow.querySelector('[data-testid="subset-scissors-badge"]') !== null);
    const mosaicStitch = await waitFor(() => {
      const el = mosaicRow.querySelector('[data-testid="stitch-badge"]') as HTMLElement | null;
      assert.ok(el !== null);
      return el;
    });
    assert.equal(mosaicStitch.textContent, "");
    assert.equal(mosaicStitch.getAttribute("data-stitch-mode"), "l2_mosaic");
    assert.equal(mosaicStitch.getAttribute("aria-label"), "跨帧无缝拼接");
    assert.equal(mosaicStitch.getAttribute("title"), "跨帧无缝拼接");
    assert.ok(mosaicStitch.className.includes("border-0") && mosaicStitch.className.includes("bg-transparent") && mosaicStitch.className.includes("p-0"));
    assert.ok(mosaicStitch.querySelector("svg") !== null);
    assert.equal(mosaicRow.textContent?.includes("拼接"), false);
    assert.equal(mosaicRow.textContent?.includes("镶嵌"), false);

    const concatRow = view.container.querySelector('[data-task-id="task-nisar-concat-full"]') as HTMLElement;
    assert.equal(concatRow.querySelector('[data-testid="subset-scissors-badge"]'), null);
    const concatStitch = await waitFor(() => {
      const el = concatRow.querySelector('[data-testid="stitch-badge"]') as HTMLElement | null;
      assert.ok(el !== null);
      return el;
    });
    assert.equal(concatStitch.textContent, "");
    assert.equal(concatStitch.getAttribute("data-stitch-mode"), "rslc_concat");
    assert.equal(concatStitch.getAttribute("aria-label"), "同轨跨帧拼接");
    assert.equal(concatStitch.getAttribute("title"), "同轨跨帧拼接");
    assert.equal(concatRow.textContent?.includes("拼接"), false);
    assert.equal(concatRow.textContent?.includes("镶嵌"), false);

    const plainRow = view.container.querySelector('[data-task-id="task-nisar-plain-full"]') as HTMLElement;
    assert.equal(plainRow.querySelector('[data-testid="stitch-badge"]'), null);
  } finally {
    clearTestDesktopShellBridge();
  }
});
