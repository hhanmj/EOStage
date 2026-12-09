import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY, type Locale } from "@/i18n";
import { GacosBatchPreviewPanel } from "./GacosBatchPreviewPanel";
import { CompanionDownloadPopover } from "./CompanionDownloadPopover";
import { ManualConditionsPanel, updateWorkbenchToolOptions } from "./ManualConditionsPanel";
import { InplaceLoginCard } from "@/shell/components/InplaceLoginCard";
import { AccountsSettingsTab } from "@/shell/components/settings/AccountsSettingsTab";
import { createAccountSettingsFixture } from "@/test-utils/account-settings-fixture";
import { clearTestDesktopShellBridge, registerTestDesktopShellBridge } from "@/lib/desktopShellBridge";
import type { SceneRow, Bbox } from "@/lib/bridge";
import type { CompanionState } from "@/lib/companionDownloadLogic";
import type { SourceDescriptor, TypedError } from "@/shell/api/types";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
  window.sessionStorage.removeItem("eostage:companion-credential-notice");
  updateWorkbenchToolOptions({
    gacosDatesText: "",
    gacosUtcHour: "10",
    gacosUtcMinute: "0",
    gacosOutputFormat: "geotiff",
  });
});

function renderInLocale(locale: Locale, node: React.ReactNode) {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, locale);
  return render(<I18nProvider>{node}</I18nProvider>);
}

const sampleAoi: Bbox = {
  west: 116.5,
  south: 31.2,
  east: 118.1,
  north: 32.6,
  crs: "EPSG:4326",
};

const gacosSource: SourceDescriptor = {
  resource_id: "atmospheric.gacos.ztd.v1",
  group_id: "gacos",
  display_name_zh: "GACOS 大气延迟改正",
  family: "sar",
  search_mode: "open_geodata",
  filter_schema_id: null,
  filter_schema_revision: null,
  result_cap: 500,
  accounts: ["gacos"],
  network_default: "direct",
  availability: "available",
  availability_reason_zh: null,
};

test("1. GACOS with 0 valid dates shows 0 batches / empty state (ZERO startDate/endDate fallback) and disables submit", () => {
  updateWorkbenchToolOptions({ gacosDatesText: "" });

  const previewView = render(
    <GacosBatchPreviewPanel
      workingAoi={sampleAoi}
      aoiLabel="合肥"
      startDate="2026-09-09"
      endDate="2026-12-09"
      gacosEmail="user@example.org"
    />
  );

  assert.match(previewView.getByTestId("gacos-batch-count-badge").textContent ?? "", /共 0 批 · 0 个日期/);
  assert.ok(previewView.getByTestId("gacos-batch-empty-state"));
  assert.strictEqual(previewView.queryByTestId("gacos-batch-card-0"), null);
  assert.strictEqual(previewView.queryByText("20260909"), null);
  assert.strictEqual(previewView.queryByText("20261209"), null);
  cleanup();

  const conditionsView = render(
    <ManualConditionsPanel
      scientificMode="sar"
      onScientificModeChange={() => {}}
      availableSources={[gacosSource]}
      activeResourceId="atmospheric.gacos.ztd.v1"
      onSelectSource={() => {}}
      onOpenCatalog={() => {}}
      platforms={[]}
      onPlatformsChange={() => {}}
      productType=""
      onProductTypeChange={() => {}}
      polarizations={[]}
      onPolarizationsChange={() => {}}
      workingAoi={sampleAoi}
      workingGeometry={{
        type: "Polygon",
        coordinates: [[[116.5, 31.2], [118.1, 31.2], [118.1, 32.6], [116.5, 32.6], [116.5, 31.2]]],
      }}
      aoiLabel="合肥"
      onReplaceAoi={() => {}}
      startDate="2026-09-09"
      endDate="2026-12-09"
      onStartDateChange={() => {}}
      onEndDateChange={() => {}}
      orbitDirection="all"
      onOrbitDirectionChange={() => {}}
      relativeOrbit=""
      onRelativeOrbitChange={() => {}}
      path=""
      onPathChange={() => {}}
      frame=""
      onFrameChange={() => {}}
      searching={false}
      onTriggerSearch={() => {}}
    />
  );

  const submitBtn = conditionsView.getByTestId("btn-start-search") as HTMLButtonElement;
  assert.strictEqual(submitBtn.disabled, true);
});

test("2. CompanionDownloadPopover jump entry switches to GACOS without toggling checkbox and closes popover", () => {
  const scenes: SceneRow[] = [
    {
      scene_id: "S1A_IW_SLC__1SDV_20240501T101500_20240501T101530_001",
      acquisition_datetime: "2024-05-01T10:15:00Z",
      footprint_bbox: [116.5, 31.2, 118.1, 32.6],
    },
  ];
  let jumpCalls = 0;
  let closeCalls = 0;
  let lastState: CompanionState = {
    preciseOrbit: true,
    dem: false,
    gacos: false,
    extentMode: "study_area",
  };

  function Harness({ resourceId }: { resourceId: string }) {
    const [state, setState] = useState<CompanionState>(lastState);
    return (
      <CompanionDownloadPopover
        isOpen={true}
        onClose={() => {
          closeCalls += 1;
        }}
        activeResourceId={resourceId}
        selectedScenes={scenes}
        workingAoiBbox={sampleAoi}
        companionState={state}
        onCompanionStateChange={(next) => {
          setState(next);
          lastState = next;
        }}
        onJumpToGacos={() => {
          jumpCalls += 1;
        }}
      />
    );
  }

  const s1View = render(<Harness resourceId="science.sentinel-1.standard.v1" />);
  const jumpBtn = s1View.getByTestId("btn-jump-to-gacos");
  fireEvent.click(jumpBtn);
  assert.strictEqual(jumpCalls, 1);
  assert.strictEqual(closeCalls, 1);
  assert.strictEqual(lastState.gacos, false);
  cleanup();

  // Also available for Sentinel-1 Burst
  const burstView = render(<Harness resourceId="science.sentinel-1.slc-burst.v1" />);
  assert.ok(burstView.getByTestId("btn-jump-to-gacos"));
});

test("3. GACOS panel quick-import button appears only when Sentinel-1 or Burst results exist, imports dates + UTC, and updates batch preview", () => {
  let importedCount = 0;
  const doImport = () => {
    importedCount += 1;
    updateWorkbenchToolOptions({
      gacosDatesText: "20240501\n20240513",
      gacosUtcHour: "10",
      gacosUtcMinute: "15",
    });
  };

  // Without results: quick-import buttons are hidden
  const emptyPreview = render(
    <GacosBatchPreviewPanel
      workingAoi={sampleAoi}
      aoiLabel="合肥"
      startDate={null}
      endDate={null}
      sentinel1ImportInfo={null}
      onImportFromSentinel1={doImport}
    />
  );
  assert.strictEqual(emptyPreview.queryByTestId("gacos-empty-import-s1-btn"), null);
  cleanup();

  // With Sentinel-1 Burst results: quick-import CTA in empty state imports dates and updates preview
  const burstPreview = render(
    <GacosBatchPreviewPanel
      workingAoi={sampleAoi}
      aoiLabel="合肥"
      startDate={null}
      endDate={null}
      sentinel1ImportInfo={{ sourceLabel: "Sentinel-1 Burst", dateCount: 2, usedCheckedOnly: true }}
      onImportFromSentinel1={doImport}
    />
  );
  const emptyImportBtn = burstPreview.getByTestId("gacos-empty-import-s1-btn");
  assert.ok(emptyImportBtn.textContent?.includes("Sentinel-1 Burst"));
  assert.ok(emptyImportBtn.textContent?.includes("2"));
  fireEvent.click(emptyImportBtn);
  assert.strictEqual(importedCount, 1);
  assert.match(burstPreview.getByTestId("gacos-batch-count-badge").textContent ?? "", /共 1 批 · 2 个日期/);
  assert.ok(burstPreview.getByText("20240501"));
  assert.ok(burstPreview.getByText("20240513"));
  assert.ok(burstPreview.getAllByText(/10:15 UTC/).length >= 1);
  cleanup();

  // Left-side ManualConditionsPanel quick-import button
  updateWorkbenchToolOptions({ gacosDatesText: "" });
  const condView = render(
    <ManualConditionsPanel
      scientificMode="sar"
      onScientificModeChange={() => {}}
      availableSources={[gacosSource]}
      activeResourceId="atmospheric.gacos.ztd.v1"
      onSelectSource={() => {}}
      onOpenCatalog={() => {}}
      platforms={[]}
      onPlatformsChange={() => {}}
      productType=""
      onProductTypeChange={() => {}}
      polarizations={[]}
      onPolarizationsChange={() => {}}
      workingAoi={sampleAoi}
      workingGeometry={{
        type: "Polygon",
        coordinates: [[[116.5, 31.2], [118.1, 31.2], [118.1, 32.6], [116.5, 32.6], [116.5, 31.2]]],
      }}
      aoiLabel="合肥"
      onReplaceAoi={() => {}}
      startDate={null}
      endDate={null}
      onStartDateChange={() => {}}
      onEndDateChange={() => {}}
      orbitDirection="all"
      onOrbitDirectionChange={() => {}}
      relativeOrbit=""
      onRelativeOrbitChange={() => {}}
      path=""
      onPathChange={() => {}}
      frame=""
      onFrameChange={() => {}}
      searching={false}
      onTriggerSearch={() => {}}
      gacosSentinel1ImportInfo={{ sourceLabel: "Sentinel-1", dateCount: 2, usedCheckedOnly: false }}
      onImportGacosFromSentinel1={doImport}
    />
  );
  const leftImportBtn = condView.getByTestId("gacos-import-s1-dates-btn");
  assert.ok(leftImportBtn.textContent?.includes("Sentinel-1"));
  fireEvent.click(leftImportBtn);
  assert.strictEqual(importedCount, 2);
  assert.strictEqual((condView.getByTestId("btn-start-search") as HTMLButtonElement).disabled, false);
});

const expectedNotices: Array<{ locale: Locale; snippet: string }> = [
  {
    locale: "zh-CN",
    snippet: "提示：保存账号配置后不会自动开始下载；请完成全部所需账号/凭证配置后，返回重新勾选并提交配套下载。",
  },
  {
    locale: "en",
    snippet: "Note: Saving credentials will not start the download automatically. After configuring all required accounts, return and re-select your companion download.",
  },
  {
    locale: "ja",
    snippet: "ヒント：アカウント設定を保存してもダウンロードは自動開始されません。必要なアカウント設定をすべて完了後、戻って付随ダウンロードを再選択してください。",
  },
];

for (const entry of expectedNotices) {
  test(`4. (${entry.locale}) Companion missing-credential modal & AccountsSettingsTab render clear no-auto-download notice`, () => {
    const gacosMissingErr: TypedError & { companion_setup?: boolean } = {
      code: "GACOS_EMAIL_NOT_CONFIGURED",
      message_zh: "尚未配置 GACOS 接收邮箱",
      retryable: false,
      needs_account: "gacos",
      needs_user_confirmation: false,
      companion_setup: true,
    };

    const cardView = renderInLocale(
      entry.locale,
      <InplaceLoginCard
        error={gacosMissingErr}
        onClose={() => {}}
        onOpenSettings={() => {}}
      />
    );
    const cardNotice = cardView.getByTestId("companion-credential-no-auto-download-notice");
    assert.ok(cardNotice.textContent?.includes(entry.snippet));
    cleanup();

    const fixture = createAccountSettingsFixture();
    registerTestDesktopShellBridge(fixture.bridge);
    const settingsView = renderInLocale(
      entry.locale,
      <AccountsSettingsTab companionSetupNotice={true} />
    );
    const settingsNotice = settingsView.getByTestId("companion-credential-setup-notice");
    assert.ok(settingsNotice.textContent?.includes(entry.snippet));
  });
}

test("5. Negative & one-shot scoping: normal non-companion login and normal Settings -> Accounts visits never show companion notice", () => {
  // 1) Normal non-companion InplaceLoginCard (even for earthdata or gacos without companion flag)
  const normalErr: TypedError = {
    code: "AUTH_REQUIRED",
    message_zh: "请先登录 Earthdata",
    retryable: false,
    needs_account: "earthdata",
    needs_user_confirmation: false,
  };
  const openedSettingsFor: Array<string | undefined> = [];
  const normalCard = renderInLocale(
    "zh-CN",
    <InplaceLoginCard
      error={normalErr}
      onClose={() => {}}
      onOpenSettings={(acc) => openedSettingsFor.push(acc)}
    />
  );
  assert.strictEqual(normalCard.queryByTestId("companion-credential-no-auto-download-notice"), null);
  fireEvent.click(normalCard.getByRole("button", { name: "前往账号设置" }));
  assert.deepEqual(openedSettingsFor, ["earthdata"]);
  cleanup();

  // 2) Normal Settings -> Accounts visit (even after expanding GACOS card) must NOT show companion notice
  const fixture = createAccountSettingsFixture();
  registerTestDesktopShellBridge(fixture.bridge);
  const normalSettings = renderInLocale("zh-CN", <AccountsSettingsTab />);
  assert.strictEqual(normalSettings.queryByTestId("companion-credential-setup-notice"), null);
  const gacosCard = normalSettings.container.querySelector("#account-card-gacos") as HTMLElement;
  assert.ok(gacosCard);
  fireEvent.click(gacosCard.querySelector("button") as HTMLButtonElement);
  assert.strictEqual(normalSettings.queryByTestId("companion-credential-setup-notice"), null);
  cleanup();

  // 3) One-shot sessionStorage flag shows notice once and clears on subsequent non-companion focus event
  window.sessionStorage.setItem("eostage:companion-credential-notice", "1");
  const companionSettings = renderInLocale("zh-CN", <AccountsSettingsTab />);
  assert.ok(companionSettings.getByTestId("companion-credential-setup-notice"));
  assert.strictEqual(window.sessionStorage.getItem("eostage:companion-credential-notice"), null);
  fireEvent(
    window,
    new window.CustomEvent("eostage:focus-account-card", { detail: { accountId: "cdse" } })
  );
  assert.strictEqual(companionSettings.queryByTestId("companion-credential-setup-notice"), null);
});

test("6. Wired InplaceLoginCard -> onOpenSettings -> AccountsSettingsTab handoff preserves one-shot notice for companion and suppresses it for normal login", () => {
  const fixture = createAccountSettingsFixture();
  registerTestDesktopShellBridge(fixture.bridge);

  function HandoffHarness({ companion }: { companion: boolean }) {
    const [err, setErr] = useState<(TypedError & { companion_setup?: boolean }) | null>(() => {
      if (companion) {
        window.sessionStorage.setItem("eostage:companion-credential-notice", "1");
      } else {
        window.sessionStorage.removeItem("eostage:companion-credential-notice");
      }
      return {
        code: companion ? "GACOS_EMAIL_NOT_CONFIGURED" : "AUTH_REQUIRED",
        message_zh: companion ? "尚未配置 GACOS 接收邮箱" : "请先登录 Earthdata",
        retryable: false,
        needs_account: companion ? "gacos" : "earthdata",
        needs_user_confirmation: false,
        ...(companion ? { companion_setup: true } : {}),
      };
    });
    const [route, setRoute] = useState<"workbench" | "settings">("workbench");

    return (
      <div>
        {err && (
          <InplaceLoginCard
            error={err}
            fromCompanionDownload={Boolean(err.companion_setup)}
            onClose={() => {
              // Mirrors DesktopWorkbench.onCloseInlineLogin: clears flag on dismiss
              window.sessionStorage.removeItem("eostage:companion-credential-notice");
              setErr(null);
            }}
            onOpenSettings={(accountId) => {
              if (err.companion_setup) {
                window.sessionStorage.setItem("eostage:companion-credential-notice", "1");
              } else {
                window.sessionStorage.removeItem("eostage:companion-credential-notice");
              }
              if (accountId) {
                window.sessionStorage.setItem("eostage:pending-focus-account", accountId);
              }
              setErr(null);
              setRoute("settings");
            }}
          />
        )}
        {route === "settings" && <AccountsSettingsTab />}
      </div>
    );
  }

  // 1) Companion handoff: clicking "前往账号设置" preserves one-shot notice into AccountsSettingsTab
  const companionView = renderInLocale("zh-CN", <HandoffHarness companion={true} />);
  assert.ok(companionView.getByTestId("companion-credential-no-auto-download-notice"));
  fireEvent.click(companionView.getByRole("button", { name: "前往账号设置" }));
  assert.ok(companionView.getByTestId("companion-credential-setup-notice"));
  cleanup();

  // 2) Normal login handoff: clicking "前往账号设置" must NOT show notice in AccountsSettingsTab
  const normalView = renderInLocale("zh-CN", <HandoffHarness companion={false} />);
  assert.strictEqual(normalView.queryByTestId("companion-credential-no-auto-download-notice"), null);
  fireEvent.click(normalView.getByRole("button", { name: "前往账号设置" }));
  assert.strictEqual(normalView.queryByTestId("companion-credential-setup-notice"), null);
  cleanup();

  // 3) Dismissing companion login card via Cancel/Close clears the flag
  const cancelView = renderInLocale("zh-CN", <HandoffHarness companion={true} />);
  fireEvent.click(cancelView.getByRole("button", { name: "稍后处理" }));
  assert.strictEqual(window.sessionStorage.getItem("eostage:companion-credential-notice"), null);
});
