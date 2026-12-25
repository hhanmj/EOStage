import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { act, useState } from "react";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { within, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY, translate } from "../../i18n";
import { routeMeta } from "../../shell/api/shellRoutes";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createAccountSettingsFixture } from "@/test-utils/account-settings-fixture";
import type { SourceDescriptor } from "../../shell/api/types";
import { isSettingsModalOpen } from "../../shell/api/settingsModalLayer";
import { ModalOverlay } from "../ui/ModalOverlay";
import { DataSourceCatalogModal } from "./DataSourceCatalogModal";

const hooks = registerHooks({
  load(url, context, nextLoad) {
    if (
      url.endsWith("/AccountsSettingsTab.tsx") ||
      url.endsWith("/DesktopAgentWorkbench.tsx")
    ) {
      const raw = readFileSync(fileURLToPath(url), "utf8");
      const source = url.endsWith("/AccountsSettingsTab.tsx")
        ? `const import_meta = { env: { DEV: false } };\n${raw.replaceAll("import.meta.env", "import_meta.env")}`
        : `import.meta.env ??= { DEV: true };\n${raw}`;
      return {
        format: "module",
        shortCircuit: true,
        source: transformSync(source, { loader: "tsx", format: "esm" }).code,
      };
    }
    return nextLoad(url, context);
  },
});

const { AccountsSettingsTab, resetAccountsSettingsTabCache } = await import(
  "../../shell/components/settings/AccountsSettingsTab"
);
const { SettingsModal } = await import("../SettingsModal");
const { DesktopActivityRail } = await import("./DesktopActivityRail");
hooks.deregister();

const sampleSources: SourceDescriptor[] = [
  {
    resource_id: "science.sentinel-1.standard.v1",
    group_id: "earthdata",
    family: "sar",
    display_name_zh: "Sentinel-1",
    availability: "available",
    accounts: ["earthdata"],
    search_modes: ["bbox", "time"],
    download_modes: ["scene"],
  },
  {
    resource_id: "science.sentinel-2.l2a.v1",
    group_id: "cdse",
    family: "optical",
    display_name_zh: "Sentinel-2 L2A",
    availability: "available",
    accounts: ["cdse"],
    search_modes: ["bbox", "time"],
    download_modes: ["scene"],
  },
  {
    resource_id: "science.comet.licsar.v1",
    group_id: "comet",
    family: "sar",
    display_name_zh: "COMET-LiCSAR",
    availability: "available",
    accounts: [],
    search_modes: ["bbox", "time"],
    download_modes: ["scene"],
  },
];

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  resetAccountsSettingsTabCache();
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
  window.localStorage.removeItem("eostage.dataCatalog.lastState.v1");
});

test("DataSourceCatalogModal closes immediately on Escape (except IME composing)", async () => {
  function Harness() {
    const [open, setOpen] = useState(true);
    return (
      <I18nProvider>
        <DataSourceCatalogModal
          isOpen={open}
          onClose={() => setOpen(false)}
          availableSources={sampleSources}
          activeResourceId="science.sentinel-1.standard.v1"
          onSelectSource={() => {}}
        />
      </I18nProvider>
    );
  }

  const view = render(<Harness />);
  const modal = view.getByTestId("data-source-catalog-modal");
  const searchInput = modal.querySelector("input") as HTMLInputElement;
  searchInput.focus();
  fireEvent.change(searchInput, { target: { value: "Sentinel" } });

  // IME composition Escape (isComposing or WKWebView keyCode 229) must not close the modal
  fireEvent.keyDown(window, { key: "Escape", isComposing: true });
  assert.ok(view.queryByTestId("data-source-catalog-modal") !== null);
  fireEvent.keyDown(window, { key: "Escape", isComposing: false, keyCode: 229 });
  assert.ok(view.queryByTestId("data-source-catalog-modal") !== null);

  // Regular Escape closes immediately even when search input is focused and non-empty
  fireEvent.keyDown(window, { key: "Escape" });
  await waitFor(() => {
    assert.ok(view.queryByTestId("data-source-catalog-modal") === null);
  });
});

test("DataSourceCatalogModal registers top-modal layer so capture-phase overlay and drawer yield Escape", async () => {
  let captureOverlayClosed = 0;
  let catalogClosed = 0;
  const onCaptureKeyDown = (event: KeyboardEvent) => {
    if (event.key === "Escape") {
      if (event.defaultPrevented || isSettingsModalOpen()) return;
      event.stopPropagation();
      captureOverlayClosed += 1;
    }
  };
  window.addEventListener("keydown", onCaptureKeyDown, true);
  try {
    function Harness() {
      const [open, setOpen] = useState(true);
      return (
        <I18nProvider>
          <DataSourceCatalogModal
            isOpen={open}
            onClose={() => {
              catalogClosed += 1;
              setOpen(false);
            }}
            availableSources={sampleSources}
            activeResourceId="science.sentinel-1.standard.v1"
            onSelectSource={() => {}}
          />
        </I18nProvider>
      );
    }
    const view = render(<Harness />);
    assert.equal(isSettingsModalOpen(), true);

    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => {
      assert.equal(catalogClosed, 1);
      assert.ok(view.queryByTestId("data-source-catalog-modal") === null);
    });
    assert.equal(captureOverlayClosed, 0);
    assert.equal(isSettingsModalOpen(), false);
  } finally {
    window.removeEventListener("keydown", onCaptureKeyDown, true);
  }
});

test("DataSourceCatalogModal yields Escape and blocks Enter/Arrow leaks when another ModalOverlay stacks above it", async () => {
  let catalogClosed = 0;
  let topModalClosed = 0;
  const selectedIds: string[] = [];

  function StackedHarness() {
    const [catalogOpen, setCatalogOpen] = useState(true);
    const [topOpen, setTopOpen] = useState(true);
    return (
      <I18nProvider>
        <DataSourceCatalogModal
          isOpen={catalogOpen}
          onClose={() => {
            catalogClosed += 1;
            setCatalogOpen(false);
          }}
          availableSources={sampleSources}
          activeResourceId="science.sentinel-1.standard.v1"
          onSelectSource={(id) => selectedIds.push(id)}
        />
        {topOpen && (
          <ModalOverlay
            closeOnEscape={true}
            data-testid="stacked-top-modal"
            onClose={() => {
              topModalClosed += 1;
              setTopOpen(false);
            }}
          >
            <div>Upper overlay</div>
          </ModalOverlay>
        )}
      </I18nProvider>
    );
  }

  const view = render(<StackedHarness />);
  assert.ok(view.queryByTestId("data-source-catalog-modal") !== null);
  assert.ok(view.queryByTestId("stacked-top-modal") !== null);

  // Enter and ArrowDown must not leak into background DataSourceCatalogModal
  fireEvent.keyDown(window, { key: "ArrowDown" });
  fireEvent.keyDown(window, { key: "Enter" });
  assert.equal(selectedIds.length, 0);
  assert.equal(catalogClosed, 0);

  // First Escape with keyCode 229 must not close top modal or catalog modal
  fireEvent.keyDown(window, { key: "Escape", isComposing: false, keyCode: 229 });
  assert.equal(topModalClosed, 0);
  assert.equal(catalogClosed, 0);

  // First real Escape closes ONLY top modal
  fireEvent.keyDown(window, { key: "Escape" });
  await waitFor(() => {
    assert.equal(topModalClosed, 1);
    assert.ok(view.queryByTestId("stacked-top-modal") === null);
  });
  assert.equal(catalogClosed, 0);
  assert.ok(view.queryByTestId("data-source-catalog-modal") !== null);

  // Second Escape now closes DataSourceCatalogModal
  fireEvent.keyDown(window, { key: "Escape" });
  await waitFor(() => {
    assert.equal(catalogClosed, 1);
    assert.ok(view.queryByTestId("data-source-catalog-modal") === null);
  });
});

test("DataSourceCatalogModal resets radar band filter on non-radar categories and hides dead chips", async () => {
  window.localStorage.setItem(
    "eostage.dataCatalog.lastState.v1",
    JSON.stringify({
      activeCategory: "primary-optical",
      highlightedId: "science.sentinel-2.l2a.v1",
      bandFilter: "C",
      accountFilter: "all",
      geeTheme: "all",
      scrollTop: 0,
    })
  );

  const view = render(
    <I18nProvider>
      <DataSourceCatalogModal
        isOpen={true}
        onClose={() => {}}
        availableSources={sampleSources}
        activeResourceId="science.sentinel-2.l2a.v1"
        onSelectSource={() => {}}
      />
    </I18nProvider>
  );

  // Stale optical + bandFilter="C" coerces to "all" so Sentinel-2 stays visible and band chips stay hidden
  assert.ok(view.container.querySelector("[data-resource-id='science.sentinel-2.l2a.v1']") !== null);
  assert.ok(view.queryByTestId("catalog-band-filter-group") === null);

  // Cross-category search reveals radar band chips; clicking C then clearing search resets back to "all"
  const searchInput = view.getByTestId("data-source-catalog-modal").querySelector("input") as HTMLInputElement;
  fireEvent.change(searchInput, { target: { value: "Sentinel" } });
  await waitFor(() => {
    assert.ok(view.queryByTestId("catalog-band-filter-group") !== null);
  });
  fireEvent.click(view.getByTestId("catalog-band-chip-C"));
  fireEvent.change(searchInput, { target: { value: "" } });
  await waitFor(() => {
    assert.ok(view.queryByTestId("catalog-band-filter-group") === null);
    assert.ok(view.container.querySelector("[data-resource-id='science.sentinel-2.l2a.v1']") !== null);
  });

  // Switch to SAR -> select C -> switch to Optical -> no 0-item trap and no dead band chips
  fireEvent.click(view.getByTestId("catalog-nav-primary-sar"));
  assert.ok(view.queryByTestId("catalog-band-filter-group") !== null);
  fireEvent.click(view.getByTestId("catalog-band-chip-C"));
  fireEvent.click(view.getByTestId("catalog-nav-primary-optical"));
  assert.ok(view.queryByTestId("catalog-band-filter-group") === null);
  assert.ok(view.container.querySelector("[data-resource-id='science.sentinel-2.l2a.v1']") !== null);
});

test("DataSourceCatalogModal auto-closes on route hashchange unless protected", async () => {
  let closeCount = 0;
  const view = render(
    <I18nProvider>
      <DataSourceCatalogModal
        isOpen={true}
        onClose={() => {
          closeCount += 1;
        }}
        availableSources={sampleSources}
        activeResourceId="science.sentinel-1.standard.v1"
        onSelectSource={() => {}}
      />
    </I18nProvider>
  );
  assert.ok(view.queryByTestId("data-source-catalog-modal") !== null);

  act(() => {
    window.dispatchEvent(new Event("hashchange"));
  });
  await waitFor(() => {
    assert.equal(closeCount, 1);
  });

  cleanup();
  let protectedCloseCount = 0;
  render(
    <I18nProvider>
      <DataSourceCatalogModal
        isOpen={true}
        closeOnHashChange={false}
        onClose={() => {
          protectedCloseCount += 1;
        }}
        availableSources={sampleSources}
        activeResourceId="science.sentinel-1.standard.v1"
        onSelectSource={() => {}}
      />
    </I18nProvider>
  );
  act(() => {
    window.dispatchEvent(new Event("hashchange"));
  });
  assert.equal(protectedCloseCount, 0);
});

test("DataSourceCatalogModal moves optical out of Band chips and avoids duplicate key/credential copy", () => {
  window.localStorage.setItem(
    "eostage.dataCatalog.lastState.v1",
    JSON.stringify({
      activeCategory: "primary-all",
      highlightedId: "science.sentinel-1.standard.v1",
      bandFilter: "optical",
      accountFilter: "all",
      geeTheme: "all",
      scrollTop: 0,
    })
  );

  const view = render(
    <I18nProvider>
      <DataSourceCatalogModal
        isOpen={true}
        onClose={() => {}}
        availableSources={sampleSources}
        activeResourceId="science.sentinel-1.standard.v1"
        accountStatuses={{ earthdata: "credentials_missing", cdse: "credentials_missing" }}
        onSelectSource={() => {}}
      />
    </I18nProvider>
  );

  // Band filter chips contain only radar bands (no Optical chip)
  const bandGroup = view.getByTestId("catalog-band-filter-group");
  assert.ok(within(bandGroup).queryByText("光学") === null);
  assert.ok(within(bandGroup).getByTestId("catalog-band-chip-all") !== null);
  assert.ok(within(bandGroup).getByTestId("catalog-band-chip-C") !== null);
  assert.ok(within(bandGroup).getByTestId("catalog-band-chip-L") !== null);
  assert.ok(within(bandGroup).getByTestId("catalog-band-chip-S") !== null);
  // Optical remains in primary category navigation
  assert.ok(view.queryByTestId("catalog-nav-primary-optical") !== null);

  // Stale persisted bandFilter="optical" falls back so Sentinel-1 (C-band) stays visible
  assert.ok(view.container.querySelector("[data-resource-id='science.sentinel-1.standard.v1']") !== null);

  // Credential guidance card renders a single KeyRound icon and non-repetitive copy
  const guidanceCard = view.getByTestId("catalog-credential-guidance-card");
  const keyIcons = guidanceCard.querySelectorAll("svg.lucide-key-round");
  assert.equal(keyIcons.length, 1);
  assert.equal((guidanceCard.textContent ?? "").includes("（Earthdata）"), false);
});

test("SettingsModal removes duplicate busy-send title and separates active/hover nav hierarchy", () => {
  const view = render(
    <I18nProvider>
      <SettingsModal open={true} onClose={() => {}} initialCategory="appearance" />
    </I18nProvider>
  );

  const busySection = view.getByTestId("busy-send-settings-section");
  const matches = within(busySection).getAllByText("回复进行中发送新消息");
  assert.equal(matches.length, 1);
  assert.ok(busySection.querySelector("h4") === null);

  // Embedded nav uses 4px token spacing and distinct semantic active vs hover classes
  const basicGroup = view.container.querySelector("[data-settings-group='basic']") as HTMLElement;
  assert.ok(basicGroup.className.includes("gap-1"));
  const activeBtn = view.getByTestId("settings-nav-appearance");
  const inactiveBtn = view.getByTestId("settings-nav-models");
  assert.equal(activeBtn.getAttribute("data-active"), "true");
  assert.ok(activeBtn.className.includes("eo-settings-nav-item"));
  assert.ok(activeBtn.className.includes("font-semibold"));
  assert.equal(inactiveBtn.getAttribute("data-active"), "false");
  assert.equal(inactiveBtn.className.includes("bg-sp-selected"), false);

  cleanup();

  // DesktopActivityRail unified settings nav keeps gap-0.5 and distinct active vs hover classes
  const railView = render(
    <I18nProvider>
      <DesktopActivityRail
        activeRoute="settings"
        settingsCategory="models"
        onNavigate={() => {}}
        expanded
      />
    </I18nProvider>
  );
  const railNav = railView.getByTestId("rail-settings-grouped-nav");
  const railBasicGroup = railNav.querySelector("[data-settings-group='basic']") as HTMLElement;
  assert.ok(railBasicGroup.className.includes("gap-0.5"));
  const railHighlight = railView.getByTestId("rail-settings-spring-highlight");
  assert.ok(railHighlight.className.includes("eo-settings-nav-hover-pill"));
  assert.equal(railHighlight.className.includes("bg-sp-selected"), false);
  const railModels = railNav.querySelector("[aria-current='page']") as HTMLElement;
  assert.ok(railModels.className.includes("font-semibold"));
  assert.ok(railModels.className.includes("eo-settings-nav-item"));
});

test("AccountsSettingsTab demotes unconfigured state, aligns NISAR wording, drops period, and omits redundant open badges", async () => {
  const fixture = createAccountSettingsFixture();
  (fixture.bridge.application as any).unified = {
    accountSessionStatuses: async () => [
      { provider: "cdse", state: "logged_in" },
      { provider: "earthdata", state: "credentials_missing" },
      { provider: "bhoonidhi", state: "credentials_missing" },
      { provider: "usgs_m2m", state: "credentials_missing" },
      { provider: "mpc", state: "not_required" },
      { provider: "opentopography", state: "credentials_missing" },
      { provider: "gacos", state: "credentials_missing" },
    ],
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(
    <I18nProvider>
      <AccountsSettingsTab />
    </I18nProvider>
  );

  // Configured CDSE keeps green status badge with icon
  const cdseCard = view.container.querySelector("#account-card-cdse") as HTMLElement;
  await waitFor(() => {
    const okBadge = within(cdseCard).getByText("已配置");
    assert.ok(okBadge.className.includes("bg-sp-success-bg"));
    assert.ok(okBadge.className.includes("text-sp-success-text"));
    assert.ok(okBadge.querySelector("svg") !== null);
  });

  // Unconfigured Earthdata renders quiet muted plain text with no amber pill or key icon
  const earthdataCard = view.container.querySelector("#account-card-earthdata") as HTMLElement;
  const unconfText = within(earthdataCard).getByText("未配置");
  assert.equal(unconfText.className.includes("bg-sp-warning-bg"), false);
  assert.equal(unconfText.className.includes("text-sp-warning-text"), false);
  assert.ok(unconfText.className.includes("text-sp-text-muted"));
  assert.ok(unconfText.querySelector("svg") === null);

  // NISAR L and NISAR S-Band product-level descriptions align
  assert.ok((earthdataCard.textContent ?? "").includes("NISAR L（9 级产品）"));
  const bhoonidhiCard = view.container.querySelector("#account-card-bhoonidhi") as HTMLElement;
  assert.ok((bhoonidhiCard.textContent ?? "").includes("NISAR S-Band（8 级产品）"));

  // Tianditu description has no trailing Chinese period
  const tdtDesc = translate("zh-CN", "settings.network.tiandituDescription");
  assert.equal(tdtDesc.endsWith("。"), false);
  const tiandituCard = view.container.querySelector("#account-card-tianditu") as HTMLElement;
  assert.ok((tiandituCard.textContent ?? "").includes(tdtDesc));

  // Open-access section renders zero redundant "无需认证" badges
  assert.ok(view.queryByText("无需认证") === null);
});

test("Settings naming is converged consistently across zh-CN, en, and ja locales", () => {
  assert.equal(translate("zh-CN", "shell.nav.settings"), "偏好设置");
  assert.equal(translate("zh-CN", "shell.titlebar.routes.settings"), "偏好设置");
  assert.equal(translate("zh-CN", "settings.dialog.label"), "偏好设置");
  assert.equal(translate("zh-CN", "shared.shellRoutes.settings"), "偏好设置");
  assert.equal(routeMeta("settings").label, "偏好设置");

  assert.equal(translate("en", "shell.nav.settings"), "Preferences");
  assert.equal(translate("en", "shell.titlebar.routes.settings"), "Preferences");
  assert.equal(translate("en", "settings.dialog.label"), "Preferences");
  assert.equal(translate("en", "shared.shellRoutes.settings"), "Preferences");

  assert.equal(translate("ja", "shell.nav.settings"), "環境設定");
  assert.equal(translate("ja", "shell.titlebar.routes.settings"), "環境設定");
  assert.equal(translate("ja", "settings.dialog.label"), "環境設定");
  assert.equal(translate("ja", "shared.shellRoutes.settings"), "環境設定");
});

test("Light-mode off-state switch track CSS defines high-contrast background and ring", () => {
  const css = readFileSync(
    fileURLToPath(new URL("../../index.css", import.meta.url)),
    "utf8"
  );
  const match = css.match(/\.eo-settings-switch\s*\{([^}]*)\}/);
  assert.ok(match, ".eo-settings-switch rule must exist");
  const block = match[1];
  assert.ok(block.includes("#d4d4d8"), "light-mode off switch must use #d4d4d8 track");
  assert.ok(
    block.includes("rgba(0, 0, 0, 0.1)"),
    "light-mode off switch must define hairline ring"
  );
  assert.ok(
    css.includes('.dark .eo-settings-switch'),
    "dark-mode off switch override must stay defined"
  );
});
