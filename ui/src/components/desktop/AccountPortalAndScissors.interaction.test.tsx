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
