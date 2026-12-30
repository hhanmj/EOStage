import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { act } from "react";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { within, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { clearTestDesktopShellBridge, registerTestDesktopShellBridge } from "@/lib/desktopShellBridge";
import { createAccountSettingsFixture } from "@/test-utils/account-settings-fixture";
import { TIANDITU_TOKEN_UPDATED_EVENT } from "@/lib/mapRuntimeCredentials";
import { NetworkProxySettingsTab } from "./NetworkProxySettingsTab";
import { StorageSettingsTab } from "./StorageSettingsTab";

const hooks = registerHooks({
  load(url, context, nextLoad) {
    if (url.endsWith("/AccountsSettingsTab.tsx")) {
      const source = `const import_meta = { env: { DEV: false } };\n${readFileSync(fileURLToPath(url), "utf8").replaceAll("import.meta.env", "import_meta.env")}`;
      return { format: "module", shortCircuit: true, source: transformSync(source, { loader: "tsx", format: "esm" }).code };
    }
    return nextLoad(url, context);
  },
});
const {
  AccountsSettingsTab,
  getAccountMonitoringTier,
  getAccountsSettingsTabCacheSnapshot,
  notifyAccountAuthInvalidated,
  notifyAccountPassiveAuthOutcome,
  prewarmAccountsMonitoringOnStartup,
  resetAccountsSettingsTabCache,
  setAccountsMonitoringTtlForTests,
} = await import("./AccountsSettingsTab");
const {
  DesktopBhoonidhiAccountPanel,
  DesktopCdseAccountPanel,
  DesktopEarthdataAccountPanel,
  DesktopUsgsAccountPanel,
} = await import("@/components/desktop/DesktopAccountPanels");
hooks.deregister();

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  resetAccountsSettingsTabCache();
});

test("account-backed sources (including OpenTopography, GACOS, GEE) precede anonymous MPC and show dynamic 59-channel coverage", () => {
  const view = render(<AccountsSettingsTab />);
  const ids = Array.from(view.container.querySelectorAll("[id^='account-card-']")).map((element) => element.id);
  assert.deepEqual(ids, [
    "account-card-cdse",
    "account-card-earthdata",
    "account-card-bhoonidhi",
    "account-card-usgs_m2m",
    "account-card-opentopography",
    "account-card-gacos",
    "account-card-gee",
    "account-card-tianditu",
    "account-card-mpc",
  ]);
  assert.ok(ids.indexOf("account-card-opentopography") < ids.indexOf("account-card-mpc"));
  assert.ok(ids.indexOf("account-card-gacos") < ids.indexOf("account-card-mpc"));
  assert.ok(ids.indexOf("account-card-gee") < ids.indexOf("account-card-mpc"));
  assert.ok(ids.indexOf("account-card-tianditu") < ids.indexOf("account-card-mpc"));

  // Unconfigured providers render quiet muted plain text "未配置" without amber pill or key icon
  const cdseCard = view.container.querySelector("#account-card-cdse") as HTMLElement;
  const cdseBadge = within(cdseCard).getByText("未配置");
  assert.ok(cdseBadge);
  assert.equal(cdseBadge.className.includes("bg-sp-warning-bg"), false);
  assert.equal(cdseBadge.className.includes("text-sp-warning-text"), false);
  assert.ok(cdseBadge.className.includes("text-sp-text-muted"));
  assert.ok(cdseBadge.querySelector("svg") === null);

  assert.ok(view.queryByTestId("accounts-51-channel-summary") === null);
  const bhoonidhiCard = view.container.querySelector("#account-card-bhoonidhi") as HTMLElement;
  assert.ok(within(bhoonidhiCard).queryByText("覆盖 1 个数据源") === null);
  assert.ok(within(bhoonidhiCard).getByText("NISAR S-Band（8 级产品）、EOS-04 MRS L2B / 土壤湿度、ResourceSat LISS-4 与 IRS-1A 历史光学"));
  assert.ok(view.getByTestId("open-direct-channels-summary").textContent?.includes("COMET-LiCSAR"));

  assert.equal(view.queryByText("默认数据落盘存储根路径"), null);
  assert.equal(view.queryByRole("button", { name: "更改目录" }), null);
  assert.equal(view.queryByText("已登录"), null);
  assert.equal(view.queryByText("本机凭据"), null);
  assert.equal(view.queryByText("运行状态"), null);
});

test("configured GACOS displays 管理 button instead of 配置", async () => {
  const fixture = createAccountSettingsFixture();
  fixture.values.set("gacos_email", "researcher@university.edu");
  (fixture.bridge.application as any).unified = {
    accountSessionStatuses: async () => [
      { provider: "cdse", state: "credentials_missing" },
      { provider: "usgs_m2m", state: "credentials_missing" },
      { provider: "earthdata", state: "credentials_missing" },
      { provider: "bhoonidhi", state: "credentials_missing" },
      { provider: "mpc", state: "not_required" },
      { provider: "opentopography", state: "logged_in" },
      { provider: "gacos", state: "logged_in" },
    ],
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(<AccountsSettingsTab />);
  const gacosCard = view.container.querySelector("#account-card-gacos") as HTMLElement;
  await waitFor(() => {
    assert.ok(within(gacosCard).getByText("已配置"));
    assert.ok(within(gacosCard).getByRole("button", { name: "管理" }));
  });
});

test("GEE secret stays masked after save instead of vanishing, and supports eye reveal/hide", async () => {
  const fixture = createAccountSettingsFixture();
  let savedGeeSecret = "";
  let savedProjectId = "";
  (fixture.bridge.application as any).openGeodataQuery = async (req: any) => {
    if (req.dataset === "gee_account_status") {
      return {
        ok: true,
        configured: Boolean(savedGeeSecret),
        has_secret: Boolean(savedGeeSecret),
        project_id: savedProjectId,
        auth_mode: "oauth_token",
        client_email: "",
      };
    }
    if (req.dataset === "gee_account_save") {
      savedProjectId = req.code || "";
      if (req.sql) savedGeeSecret = req.sql;
      return { ok: true, configured: true, project_id: savedProjectId, auth_mode: req.keyword };
    }
    if (req.dataset === "gee_account_reveal") {
      return { ok: true, value: savedGeeSecret };
    }
    return { ok: true };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(<AccountsSettingsTab />);
  fireEvent.click(view.getByTestId("gee-account-expand-btn"));
  fireEvent.click(view.getByTestId("gee-auth-mode-oauth"));

  const projectInput = view.getByTestId("gee-project-id") as HTMLInputElement;
  const secretInput = view.getByTestId("gee-secret-input") as HTMLTextAreaElement;
  assert.ok(projectInput.className.includes("font-sans"));

  fireEvent.change(projectInput, { target: { value: "ee-sceneport-prod" } });
  fireEvent.change(secretInput, { target: { value: "ya29.synthetic-gee-token-999" } });
  fireEvent.click(view.getByTestId("gee-account-save-btn"));

  await waitFor(() => {
    assert.ok(secretInput.value.includes("••••••••"), "GEE secret must remain masked after save rather than emptying");
  });

  // Clicking reveal button reveals the saved token; clicking again masks it back
  const revealBtn = view.getByTestId("gee-secret-reveal-btn");
  fireEvent.click(revealBtn);
  await waitFor(() => {
    assert.equal(secretInput.value, "ya29.synthetic-gee-token-999");
  });
  fireEvent.click(revealBtn);
  await waitFor(() => {
    assert.ok(secretInput.value.includes("••••••••"));
  });
});

test("GEE card inside AccountsSettingsTab renders live quota tier, local EECU ledger, cardless note, and unlocked billing progress bar without duplicating #account-card-gee", async () => {
  const fixture = createAccountSettingsFixture();
  let billingUnlocked = false;
  (fixture.bridge.application as any).openGeodataQuery = async (req: any) => {
    if (req.dataset === "gee_account_status") {
      return {
        ok: true,
        configured: true,
        gee_ready: true,
        has_secret: true,
        project_id: "ee-sceneport-quota",
        auth_mode: "service_account",
        client_email: "gee-bot@ee-sceneport-quota.iam.gserviceaccount.com",
      };
    }
    if (req.dataset === "gee_quota_status") {
      if (req.gee_params?.refresh === true) {
        billingUnlocked = true;
      }
      return {
        ok: true,
        configured: true,
        project_id: "ee-sceneport-quota",
        registration_state: "REGISTERED_NOT_COMMERCIALLY",
        account_tier: billingUnlocked ? "noncommercial_contributor" : "noncommercial_community",
        account_tier_label: billingUnlocked
          ? "进阶科研档 (Contributor)"
          : "非商业科研档 (Community)",
        monthly_limit_eecu_seconds: billingUnlocked ? 3600000 : 540000,
        monthly_limit_eecu_hours: billingUnlocked ? 1000 : 150,
        daily_limit_eecu_seconds: null,
        read_requests_per_minute: 6000,
        parallelism_restricted: billingUnlocked,
        last_quota_status_header: billingUnlocked ? "parallelism_restricted=true" : null,
        cloud_monitoring: billingUnlocked
          ? {
              unlocked: true,
              reason: null,
              monthly_used_eecu_seconds: 360000,
              monthly_used_eecu_hours: 100,
              monthly_remaining_eecu_hours: 900,
            }
          : {
              unlocked: false,
              reason: "billing_not_enabled",
              monthly_used_eecu_seconds: null,
              monthly_used_eecu_hours: null,
              monthly_remaining_eecu_hours: null,
            },
        local_ledger: {
          month_utc: "2026-11",
          total_requests: 6,
          analysis_runs: 4,
          chunk_downloads: 1,
          script_runs: 1,
          profiled_eecu_seconds: 3.75,
          has_eecu_profile: true,
          total_wall_seconds: 11.2,
          last_call_eecu_seconds: 1.25,
          last_call_wall_seconds: 2.3,
          last_updated_at_ms: 1794492000000,
        },
        fetched_at_ms: 1794492000000,
      };
    }
    return { ok: true };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(<AccountsSettingsTab />);
  assert.equal(view.container.querySelectorAll("#account-card-gee").length, 1);

  await waitFor(() => {
    assert.match(
      view.getByTestId("gee-quota-tier-badge").textContent || "",
      /非商业科研档 \(Community\) · 每月 150 小时/
    );
    assert.ok(view.getByTestId("gee-quota-ledger-panel"));
    assert.ok(view.getByTestId("gee-cloud-quota-cardless-note"));
    assert.equal(view.queryByTestId("gee-cloud-quota-progressbar"), null);
    assert.match(
      view.getByTestId("gee-local-usage-ledger").textContent || "",
      /实测云端算力 3\.75 EECU-秒/
    );
  });

  fireEvent.click(view.getByTestId("gee-refresh-quota-btn"));

  await waitFor(() => {
    assert.match(
      view.getByTestId("gee-quota-tier-badge").textContent || "",
      /进阶科研档 \(Contributor\) · 每月 1000 小时/
    );
    assert.ok(view.getByTestId("gee-quota-throttle-badge"));
    assert.equal(view.queryByTestId("gee-cloud-quota-cardless-note"), null);
    assert.match(
      view.getByTestId("gee-cloud-quota-unlocked").textContent || "",
      /全账号本月已用 100 \/ 1000 小时 · 剩余 900 小时 \(90%\)/
    );
    const bar = view.getByTestId("gee-cloud-quota-progressbar");
    assert.equal(bar.getAttribute("aria-valuemax"), "1000");
    assert.equal(bar.getAttribute("aria-valuenow"), "100");
  });
});

test("NetworkProxySettingsTab removes manual save button, auto-saves sanitized payload with toast, and lists 9 probe endpoints", async () => {
  const fixture = createAccountSettingsFixture();
  const savedPayloads: Record<string, unknown>[] = [];
  fixture.bridge.application.getNetworkSettings = async () => ({
    ok: true,
    proxy_enabled: false,
    proxy_url: "",
    cdse_network_policy: "default",
    earthdata_network_policy: "default",
    usgs_m2m_network_policy: "default",
    nisar_s_network_policy: "system",
    tianditu_token: "my-token",
  });
  fixture.bridge.application.saveNetworkSettings = async (settings) => {
    savedPayloads.push(settings as unknown as Record<string, unknown>);
    return { ok: true, settings };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(<NetworkProxySettingsTab />);
  assert.equal(view.queryByRole("button", { name: "保存网络配置" }), null);
  assert.equal(view.queryByTestId("network-tianditu-token-input"), null, "Tianditu token must not be placed under NetworkProxySettingsTab");
  assert.equal(view.queryByTestId("network-tianditu-shared-notice"), null);

  // All 10 unified channels (including GEE, Public Data Buckets, GACOS, COMET-LiCSAR) render once with portal links
  assert.ok(view.getByTestId("network-channel-row-gee"));
  assert.ok(view.getByTestId("network-channel-row-public_data"));
  assert.ok(view.getByTestId("network-channel-row-gacos"));
  assert.ok(view.getByTestId("network-channel-row-comet_licsar"));
  assert.ok(view.getByText("COMET-LiCSAR"));
  assert.equal(view.queryByTestId("network-probe-row-gee"), null);

  // Wait for initial load, then click "自动识别系统代理" -> immediate auto-save + toast
  const systemRadio = await view.findByRole("radio", { name: /自动识别系统代理/ });
  fireEvent.click(systemRadio);

  await waitFor(() => {
    assert.equal(savedPayloads.length, 1);
    assert.equal("ok" in savedPayloads[0]!, false, "must strip ok field before invoking Rust deny_unknown_fields");
    assert.equal(savedPayloads[0]!.proxy_enabled, true);
    assert.equal(savedPayloads[0]!.proxy_url, "");
    assert.equal(savedPayloads[0]!.tianditu_token, "my-token");
    assert.ok(view.getByTestId("network-autosave-toast"));
  });
});

test("AccountsSettingsTab saves and clears Tianditu token, preserves other network settings, and toggles shared-key warning + event", async () => {
  const fixture = createAccountSettingsFixture();
  const savedPayloads: Record<string, unknown>[] = [];
  let currentToken = "";
  fixture.bridge.application.getNetworkSettings = async () => ({
    ok: true,
    proxy_enabled: true,
    proxy_url: "http://127.0.0.1:7890",
    cache_enabled: true,
    cache_dir: "/tmp/eostage-cache",
    cache_limit_mb: 2048,
    asf_ssl_verify: false,
    tianditu_token: currentToken,
  });
  fixture.bridge.application.saveNetworkSettings = async (settings) => {
    const rec = settings as unknown as Record<string, unknown>;
    savedPayloads.push(rec);
    currentToken = String(rec.tianditu_token ?? "");
    return { ok: true, settings };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const dispatchedTokens: string[] = [];
  const onTokenUpdated = (event: Event) => {
    const detail = (event as CustomEvent<{ token?: string }>).detail;
    dispatchedTokens.push(String(detail?.token ?? ""));
  };
  window.addEventListener(TIANDITU_TOKEN_UPDATED_EVENT, onTokenUpdated);

  try {
    const view = render(<AccountsSettingsTab />);
    fireEvent.click(view.getByTestId("tianditu-account-expand-btn"));

    // Blank token initially shows shared-key warning notice
    const notice = await view.findByTestId("network-tianditu-shared-notice");
    assert.ok(notice !== null);

    const input = view.getByTestId("network-tianditu-token-input") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "  personal-tdt-token-2026  " } });
    fireEvent.click(view.getByTestId("network-tianditu-save-btn"));

    await waitFor(() => {
      assert.equal(savedPayloads.length, 1);
      assert.equal("ok" in savedPayloads[0]!, false);
      assert.equal(savedPayloads[0]!.tianditu_token, "personal-tdt-token-2026");
      assert.equal(savedPayloads[0]!.proxy_enabled, true);
      assert.equal(savedPayloads[0]!.proxy_url, "http://127.0.0.1:7890");
      assert.equal(savedPayloads[0]!.cache_enabled, true);
      assert.equal(savedPayloads[0]!.cache_dir, "/tmp/eostage-cache");
      assert.equal(savedPayloads[0]!.cache_limit_mb, 2048);
      assert.equal(savedPayloads[0]!.asf_ssl_verify, false);
      assert.equal(view.queryByTestId("network-tianditu-shared-notice") === null, true);
      const feedback = view.getByTestId("network-tianditu-feedback");
      assert.ok(feedback !== null);
      assert.match(feedback.textContent || "", /已保存|Saved/i);
    });
    assert.deepEqual(dispatchedTokens, ["personal-tdt-token-2026"]);

    fireEvent.click(view.getByTestId("network-tianditu-clear-btn"));

    await waitFor(() => {
      assert.equal(savedPayloads.length, 2);
      assert.equal(savedPayloads[1]!.tianditu_token, "");
      assert.equal(savedPayloads[1]!.proxy_url, "http://127.0.0.1:7890");
      assert.ok(view.queryByTestId("network-tianditu-shared-notice") !== null);
    });
    assert.deepEqual(dispatchedTokens, ["personal-tdt-token-2026", ""]);
  } finally {
    window.removeEventListener(TIANDITU_TOKEN_UPDATED_EVENT, onTokenUpdated);
  }
});

test("AccountsSettingsTab and NetworkProxySettingsTab serialize concurrent saves and re-read fresh settings to avoid proxy/token/cache_dir clobbering", async () => {
  const fixture = createAccountSettingsFixture();
  let backendState = {
    ok: true as const,
    proxy_enabled: false,
    proxy_url: "",
    cache_enabled: true,
    cache_dir: "/tmp/initial-cache",
    cache_limit_mb: 2048,
    asf_ssl_verify: true,
    tianditu_token: "",
  };
  let releaseFirstSave: (() => void) | null = null;
  let inFlightSaves = 0;
  let maxConcurrentSaves = 0;
  const savedPayloads: Record<string, unknown>[] = [];

  fixture.bridge.application.getNetworkSettings = async () => ({ ...backendState });
  fixture.bridge.application.saveNetworkSettings = async (settings) => {
    inFlightSaves += 1;
    maxConcurrentSaves = Math.max(maxConcurrentSaves, inFlightSaves);
    const rec = settings as unknown as Record<string, unknown>;
    savedPayloads.push(rec);
    if (savedPayloads.length === 1) {
      await new Promise<void>((resolve) => {
        releaseFirstSave = resolve;
      });
    }
    backendState = {
      ok: true,
      proxy_enabled: Boolean(rec.proxy_enabled),
      proxy_url: String(rec.proxy_url ?? ""),
      cache_enabled: Boolean(rec.cache_enabled),
      cache_dir: String(rec.cache_dir ?? ""),
      cache_limit_mb: Number(rec.cache_limit_mb ?? 2048),
      asf_ssl_verify: Boolean(rec.asf_ssl_verify),
      tianditu_token: String(rec.tianditu_token ?? ""),
    };
    inFlightSaves -= 1;
    return { ok: true, settings };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(
    <div>
      <NetworkProxySettingsTab />
      <AccountsSettingsTab />
    </div>,
  );
  const systemRadio = await view.findByRole("radio", { name: /自动识别系统代理/ });
  fireEvent.click(view.getByTestId("tianditu-account-expand-btn"));

  // 1. Trigger proxy mode save (blocks on deferred first save)
  fireEvent.click(systemRadio);
  await waitFor(() => {
    assert.equal(savedPayloads.length, 1);
  });

  // 2. While first save is in flight, click Save Tianditu Token concurrently
  const input = view.getByTestId("network-tianditu-token-input") as HTMLInputElement;
  fireEvent.change(input, { target: { value: "queued-tdt-token-77" } });
  fireEvent.click(view.getByTestId("network-tianditu-save-btn"));

  // Second save MUST wait in queue until first save finishes
  await new Promise((resolve) => setTimeout(resolve, 25));
  assert.equal(savedPayloads.length, 1);
  assert.equal(maxConcurrentSaves, 1);

  releaseFirstSave?.();

  await waitFor(() => {
    assert.equal(savedPayloads.length, 2);
  });
  assert.equal(maxConcurrentSaves, 1);
  assert.equal(backendState.proxy_enabled, true);
  assert.equal(backendState.tianditu_token, "queued-tdt-token-77");

  // 3. Simulate an out-of-band cache_dir update while tab stays mounted, then save again (clear token):
  //    fresh getNetworkSettings() re-read inside queue must preserve the external cache_dir.
  backendState = { ...backendState, cache_dir: "/tmp/updated-welcome-cache" };
  fireEvent.click(view.getByTestId("network-tianditu-clear-btn"));

  await waitFor(() => {
    assert.equal(savedPayloads.length, 3);
  });
  assert.equal(backendState.proxy_enabled, true);
  assert.equal(backendState.tianditu_token, "");
  assert.equal(backendState.cache_dir, "/tmp/updated-welcome-cache");
});

test("NetworkProxySettingsTab rapid proxy mode toggle/revert (system -> direct -> system) does not drop revert while first save is in flight", async () => {
  const fixture = createAccountSettingsFixture();
  let backendState = {
    ok: true as const,
    proxy_enabled: true,
    proxy_url: "",
    cache_enabled: true,
    cache_dir: "/tmp/rapid-toggle-cache",
    cache_limit_mb: 2048,
    asf_ssl_verify: false,
    tianditu_token: "keep-tk",
  };
  let releaseFirstSave: (() => void) | null = null;
  const savedPayloads: Record<string, unknown>[] = [];

  fixture.bridge.application.getNetworkSettings = async () => ({ ...backendState });
  fixture.bridge.application.saveNetworkSettings = async (settings) => {
    const rec = settings as unknown as Record<string, unknown>;
    savedPayloads.push(rec);
    if (savedPayloads.length === 1) {
      await new Promise<void>((resolve) => {
        releaseFirstSave = resolve;
      });
    }
    backendState = {
      ok: true,
      proxy_enabled: Boolean(rec.proxy_enabled),
      proxy_url: String(rec.proxy_url ?? ""),
      cache_enabled: Boolean(rec.cache_enabled),
      cache_dir: String(rec.cache_dir ?? ""),
      cache_limit_mb: Number(rec.cache_limit_mb ?? 2048),
      asf_ssl_verify: Boolean(rec.asf_ssl_verify),
      tianditu_token: String(rec.tianditu_token ?? ""),
    };
    return { ok: true, settings };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(<NetworkProxySettingsTab />);
  const systemRadio = (await view.findByRole("radio", { name: /自动识别系统代理/ })) as HTMLInputElement;
  const directRadio = view.getByRole("radio", { name: /直连/ }) as HTMLInputElement;
  await waitFor(() => {
    assert.equal(systemRadio.checked, true);
  });

  // 1. Click "direct" -> starts save #1 and blocks in-flight
  fireEvent.click(directRadio);
  await waitFor(() => {
    assert.equal(savedPayloads.length, 1);
    assert.equal(savedPayloads[0]!.proxy_enabled, false);
  });

  // 2. While save #1 ("direct") is in-flight, immediately click back to "system"
  fireEvent.click(systemRadio);
  await new Promise((resolve) => setTimeout(resolve, 25));
  assert.equal(savedPayloads.length, 1);

  releaseFirstSave?.();

  await waitFor(() => {
    assert.equal(savedPayloads.length, 2);
  });
  assert.equal(savedPayloads[1]!.proxy_enabled, true);
  assert.equal(savedPayloads[1]!.proxy_url, "");
  assert.equal(backendState.proxy_enabled, true);
  assert.equal(backendState.proxy_url, "");
  assert.equal(backendState.tianditu_token, "keep-tk");
  assert.equal(systemRadio.checked, true);
});

test("AccountsSettingsTab serializes writes across unmount/remount so an unmounted save-A never overwrites mount-B", async () => {
  const fixture = createAccountSettingsFixture();
  let backendState = {
    ok: true as const,
    proxy_enabled: true,
    proxy_url: "",
    cache_enabled: true,
    cache_dir: "/tmp/cross-mount-cache",
    cache_limit_mb: 2048,
    asf_ssl_verify: true,
    tianditu_token: "",
  };
  let releaseFirstSave: (() => void) | null = null;
  const savedTokens: string[] = [];
  let inFlightSaves = 0;
  let maxConcurrentSaves = 0;

  fixture.bridge.application.getNetworkSettings = async () => ({ ...backendState });
  fixture.bridge.application.saveNetworkSettings = async (settings) => {
    inFlightSaves += 1;
    maxConcurrentSaves = Math.max(maxConcurrentSaves, inFlightSaves);
    const rec = settings as unknown as Record<string, unknown>;
    const tok = String(rec.tianditu_token ?? "");
    savedTokens.push(tok);
    if (savedTokens.length === 1) {
      await new Promise<void>((resolve) => {
        releaseFirstSave = resolve;
      });
    }
    backendState = {
      ok: true,
      proxy_enabled: Boolean(rec.proxy_enabled),
      proxy_url: String(rec.proxy_url ?? ""),
      cache_enabled: Boolean(rec.cache_enabled),
      cache_dir: String(rec.cache_dir ?? ""),
      cache_limit_mb: Number(rec.cache_limit_mb ?? 2048),
      asf_ssl_verify: Boolean(rec.asf_ssl_verify),
      tianditu_token: tok,
    };
    inFlightSaves -= 1;
    return { ok: true, settings };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  // Mount #1: save token-A and hold it in flight
  const view1 = render(<AccountsSettingsTab />);
  fireEvent.click(view1.getByTestId("tianditu-account-expand-btn"));
  const input1 = (await view1.findByTestId("network-tianditu-token-input")) as HTMLInputElement;
  fireEvent.change(input1, { target: { value: "token-A" } });
  fireEvent.click(view1.getByTestId("network-tianditu-save-btn"));
  await waitFor(() => {
    assert.deepEqual(savedTokens, ["token-A"]);
  });

  // Switch category / unmount Mount #1 while token-A save is still held, then mount #2 and save token-B
  view1.unmount();
  const view2 = render(<AccountsSettingsTab />);
  fireEvent.click(view2.getByTestId("tianditu-account-expand-btn"));
  const input2 = (await view2.findByTestId("network-tianditu-token-input")) as HTMLInputElement;
  fireEvent.change(input2, { target: { value: "token-B" } });
  fireEvent.click(view2.getByTestId("network-tianditu-save-btn"));

  await new Promise((resolve) => setTimeout(resolve, 25));
  assert.deepEqual(savedTokens, ["token-A"], "token-B must queue behind in-flight token-A across mounts");
  assert.equal(maxConcurrentSaves, 1);

  releaseFirstSave?.();

  await waitFor(() => {
    assert.deepEqual(savedTokens, ["token-A", "token-B"]);
  });
  assert.equal(maxConcurrentSaves, 1);
  assert.equal(backendState.tianditu_token, "token-B");
});

test("GEE card auto-fills Project ID from pasted Service Account JSON when #gee-project-id is blank", async () => {
  const fixture = createAccountSettingsFixture();
  const savedRequests: Record<string, unknown>[] = [];
  (fixture.bridge.application as any).openGeodataQuery = async (req: Record<string, unknown>) => {
    if (req.dataset === "gee_account_status") {
      return { ok: true, configured: false, has_secret: false, project_id: "", auth_mode: "service_account" };
    }
    if (req.dataset === "gee_quota_status") {
      return { ok: true, configured: false };
    }
    if (req.dataset === "gee_account_save") {
      savedRequests.push(req);
      return {
        ok: true,
        configured: true,
        gee_ready: true,
        project_id: req.code,
        auth_mode: "service_account",
        client_email: "gee-bot@ee-pasted-sa-proj.iam.gserviceaccount.com",
      };
    }
    return { ok: true };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(<AccountsSettingsTab />);
  fireEvent.click(await view.findByTestId("gee-account-expand-btn"));

  const saveBtn = (await view.findByTestId("gee-account-save-btn")) as HTMLButtonElement;
  const projectInput = view.container.querySelector("#gee-project-id") as HTMLInputElement;
  const secretInput = view.container.querySelector("#gee-secret-input") as HTMLTextAreaElement;

  await waitFor(() => {
    assert.equal(projectInput.value, "");
    assert.equal(saveBtn.disabled, true);
  });

  const saJson = JSON.stringify({
    type: "service_account",
    project_id: "ee-pasted-sa-proj",
    client_email: "gee-bot@ee-pasted-sa-proj.iam.gserviceaccount.com",
    private_key: "-----BEGIN PRIVATE KEY-----\nMIIEvAIBADANBg==\n-----END PRIVATE KEY-----\n",
  });
  fireEvent.change(secretInput, { target: { value: saJson } });

  await waitFor(() => {
    assert.equal(projectInput.value, "ee-pasted-sa-proj");
    assert.equal(saveBtn.disabled, false);
  });

  fireEvent.click(saveBtn);
  await waitFor(() => {
    assert.equal(savedRequests.length, 1);
    assert.equal(savedRequests[0]!.code, "ee-pasted-sa-proj");
  });
});

test("unified open-direct channels grid merges MPC and 12 public endpoints with clickable external portal links", async () => {
  const fixture = createAccountSettingsFixture();
  const openedUrls: string[] = [];
  fixture.bridge.application.openExternalUrl = async (url: string) => {
    openedUrls.push(url);
    return { ok: true, url };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(<AccountsSettingsTab />);
  const summaryGrid = view.getByTestId("open-direct-channels-summary");
  assert.ok(summaryGrid.className.includes("eo-settings-card-row-static"), "Open direct channels container must disable container-wide hover highlight");
  const cards = summaryGrid.querySelectorAll("[data-testid^='open-channel-card-']");
  assert.equal(cards.length, 14, "Expected MPC + 13 open direct endpoints in unified 14-card grid");
  assert.ok(summaryGrid.querySelector("#account-card-mpc"), "MPC must remain inside the unified grid");

  fireEvent.click(view.getByTestId("account-portal-link-mpc"));
  fireEvent.click(view.getByTestId("open-channel-link-comet_licsar"));
  fireEvent.click(view.getByTestId("open-channel-link-overture_maps"));

  await waitFor(() => {
    assert.deepEqual(openedUrls, [
      "https://planetarycomputer.microsoft.com/catalog",
      "https://comet.nerc.ac.uk/COMET-LiCS-portal/",
      "https://overturemaps.org/",
    ]);
  });
});

test("StorageSettingsTab uses static row containers so hovering cache sub-cards does not highlight the whole block", async () => {
  const view = render(
    <StorageSettingsTab
      onGetCacheSummary={async () => ({
        ok: true,
        cache_dir: "/tmp/eostage-cache",
        sqlite_path: "/tmp/tasks.sqlite3",
        sqlite_size_bytes: 4096,
        sqlite_wal_bytes: 0,
        total_size_bytes: 239000,
        total_cap_bytes: 134200000,
        protected_notice_zh: "",
        categories: [
          {
            id: "admin_boundary_cache",
            label_zh: "行政区边界缓存",
            description_zh: "已解析的边界缓存",
            location: "sqlite",
            size_bytes: 239000,
            cap_bytes: 67100000,
            entry_count: 4,
            max_entries: 256,
            ttl_seconds: 2592000,
            clearable: true,
          },
        ],
      })}
    />,
  );
  const cacheList = await view.findByTestId("cache-category-list");
  assert.ok(cacheList.className.includes("eo-settings-card-row-static"), "Storage cache category container must disable container-wide hover highlight");
  for (const row of Array.from(view.container.querySelectorAll(".eo-settings-card-row"))) {
    assert.ok(row.className.includes("eo-settings-card-row-static"), "All static container rows in StorageSettingsTab should use eo-settings-card-row-static");
  }
});

test("AccountsSettingsTab serializes remount hydration behind pending save and syncs live token without overwriting dirty drafts", async () => {
  const fixture = createAccountSettingsFixture();
  let backendState = {
    ok: true as const,
    proxy_enabled: false,
    proxy_url: "",
    cache_enabled: true,
    cache_dir: "/tmp/remount-cache",
    cache_limit_mb: 2048,
    asf_ssl_verify: false,
    tianditu_token: "OLD",
  };
  let releaseSave!: () => void;
  let saveCalls = 0;

  fixture.bridge.application.getNetworkSettings = async () => ({ ...backendState });
  fixture.bridge.application.saveNetworkSettings = async (settings) => {
    saveCalls += 1;
    const rec = settings as unknown as Record<string, unknown>;
    if (saveCalls === 1) {
      await new Promise<void>((resolve) => {
        releaseSave = resolve;
      });
    }
    backendState = {
      ok: true,
      proxy_enabled: Boolean(rec.proxy_enabled),
      proxy_url: String(rec.proxy_url ?? ""),
      cache_enabled: Boolean(rec.cache_enabled),
      cache_dir: String(rec.cache_dir ?? ""),
      cache_limit_mb: Number(rec.cache_limit_mb ?? 2048),
      asf_ssl_verify: Boolean(rec.asf_ssl_verify),
      tianditu_token: String(rec.tianditu_token ?? ""),
    };
    return { ok: true, settings };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  // 1. Mount A reads "OLD", edits to "NEW", clicks Save (blocked on releaseSave), then unmounts immediately
  const viewA = render(<AccountsSettingsTab />);
  fireEvent.click(viewA.getByTestId("tianditu-account-expand-btn"));
  const inputA = (await viewA.findByTestId("network-tianditu-token-input")) as HTMLInputElement;
  await waitFor(() => {
    assert.equal(inputA.value, "OLD");
  });
  fireEvent.change(inputA, { target: { value: "NEW" } });
  fireEvent.click(viewA.getByTestId("network-tianditu-save-btn"));
  await waitFor(() => {
    assert.equal(saveCalls, 1);
  });
  viewA.unmount();

  // 2. Mount B while A's save is still in flight -> hydration waits in mutation queue until A finishes
  const viewB = render(<AccountsSettingsTab />);
  fireEvent.click(viewB.getByTestId("tianditu-account-expand-btn"));
  const inputB = (await viewB.findByTestId("network-tianditu-token-input")) as HTMLInputElement;

  await act(async () => {
    releaseSave();
  });

  await waitFor(() => {
    assert.equal(inputB.value, "NEW");
  });

  // 3. User edits unsaved draft in B, then external TIANDITU_TOKEN_UPDATED_EVENT arrives -> must NOT clobber draft
  fireEvent.change(inputB, { target: { value: "UNSAVED_DRAFT" } });
  act(() => {
    const EventCtor = typeof window.CustomEvent === "function" ? window.CustomEvent : CustomEvent;
    window.dispatchEvent(
      new EventCtor(TIANDITU_TOKEN_UPDATED_EVENT, { detail: { token: "EXTERNAL_SYNC" } }),
    );
  });
  assert.equal(inputB.value, "UNSAVED_DRAFT");
});

test("AccountsSettingsTab + NetworkProxySettingsTab queue token save synchronously and preserve newer draft edits", async () => {
  const fixture = createAccountSettingsFixture();
  let backendState = {
    ok: true as const,
    proxy_enabled: false,
    proxy_url: "",
    cache_enabled: true,
    cache_dir: "/tmp/queue-draft-cache",
    cache_limit_mb: 2048,
    asf_ssl_verify: false,
    tianditu_token: "TOKEN_A",
  };
  let releaseProxySave!: () => void;
  let saveCalls = 0;

  fixture.bridge.application.getNetworkSettings = async () => ({ ...backendState });
  fixture.bridge.application.saveNetworkSettings = async (settings) => {
    saveCalls += 1;
    const rec = settings as unknown as Record<string, unknown>;
    if (saveCalls === 1) {
      await new Promise<void>((resolve) => {
        releaseProxySave = resolve;
      });
    }
    backendState = {
      ok: true,
      proxy_enabled: Boolean(rec.proxy_enabled),
      proxy_url: String(rec.proxy_url ?? ""),
      cache_enabled: Boolean(rec.cache_enabled),
      cache_dir: String(rec.cache_dir ?? ""),
      cache_limit_mb: Number(rec.cache_limit_mb ?? 2048),
      asf_ssl_verify: Boolean(rec.asf_ssl_verify),
      tianditu_token: String(rec.tianditu_token ?? ""),
    };
    return { ok: true, settings };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(
    <div>
      <NetworkProxySettingsTab />
      <AccountsSettingsTab />
    </div>,
  );
  fireEvent.click(view.getByTestId("tianditu-account-expand-btn"));
  const input = (await view.findByTestId("network-tianditu-token-input")) as HTMLInputElement;
  await waitFor(() => {
    assert.equal(input.value, "TOKEN_A");
  });

  // 1. Block mutation queue with a slow proxy mode save
  fireEvent.click(view.getByRole("radio", { name: /自动识别系统代理/ }));
  await waitFor(() => {
    assert.equal(saveCalls, 1);
  });

  // 2. Edit token to TOKEN_B and submit while queue is blocked -> save button must disable immediately
  fireEvent.change(input, { target: { value: "TOKEN_B" } });
  const saveBtn = view.getByTestId("network-tianditu-save-btn") as HTMLButtonElement;
  fireEvent.click(saveBtn);
  assert.equal(saveBtn.disabled, true);
  assert.equal(input.disabled, true);

  // 3. Even if another edit TOKEN_C enters before queued save completes, completing TOKEN_B must NOT clobber TOKEN_C
  fireEvent.change(input, { target: { value: "TOKEN_C" } });
  assert.equal(input.value, "TOKEN_C");

  await act(async () => {
    releaseProxySave();
  });

  await waitFor(() => {
    assert.equal(saveCalls, 2);
    assert.equal(saveBtn.disabled, false);
  });
  assert.equal(backendState.tianditu_token, "TOKEN_B");
  assert.equal(input.value, "TOKEN_C");
});

test("OpenTopography, GACOS, GEE, and Tianditu cards render status feedback inline without mounting extra rows", async () => {
  const fixture = createAccountSettingsFixture();
  (fixture.bridge.application as any).unified = {
    ...(fixture.bridge.application as any).unified,
    accountSessionStatuses: async () => [
      { provider: "cdse", state: "credentials_missing" },
      { provider: "usgs_m2m", state: "credentials_missing" },
      { provider: "earthdata", state: "credentials_missing" },
      { provider: "bhoonidhi", state: "credentials_missing" },
      { provider: "mpc", state: "not_required" },
      { provider: "opentopography", state: "logged_in" },
      { provider: "gacos", state: "logged_in" },
    ],
  };
  fixture.bridge.credentials!.clearOpentopographyApiKey = async () => ({
    ok: false,
    error: "OpenTopography clear rejected by mock",
  });
  fixture.bridge.credentials!.clearGacosEmail = async () => ({
    ok: false,
    error: "GACOS clear rejected by mock",
  });
  const baseQueryOpenGeodata = fixture.bridge.application.queryOpenGeodata!;
  fixture.bridge.application.queryOpenGeodata = async (request) => {
    if (request.dataset === "gee_account_status") {
      return {
        ok: true,
        configured: true,
        project_id: "proj-1",
        auth_mode: "service_account",
        secret_masked: true,
        client_email: "sa@proj-1.iam.gserviceaccount.com",
      };
    }
    if (request.dataset === "gee_account_verify") {
      return {
        ok: false,
        error: "GEE service account verification timed out",
      };
    }
    return baseQueryOpenGeodata(request);
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(<AccountsSettingsTab />);

  // Expand all four built-in cards
  const otgCard = view.container.querySelector("#account-card-opentopography") as HTMLElement;
  assert.ok(otgCard !== null);
  fireEvent.click(otgCard.querySelector("button") as HTMLButtonElement);
  const gacosCard = view.container.querySelector("#account-card-gacos") as HTMLElement;
  assert.ok(gacosCard !== null);
  fireEvent.click(gacosCard.querySelector("button") as HTMLButtonElement);
  fireEvent.click(view.getByTestId("gee-account-expand-btn"));
  fireEvent.click(view.getByTestId("tianditu-account-expand-btn"));

  // 1. OpenTopography: inline feedback slot sits on the action buttons row
  const otgSlot = await view.findByTestId("opentopography-inline-feedback");
  const otgRow = otgSlot.parentElement as HTMLElement;
  const otgClearBtn = view.getByTestId("opentopography-clear-btn") as HTMLButtonElement;
  await waitFor(() => assert.equal(otgClearBtn.disabled, false));
  const otgBody = otgRow.parentElement as HTMLElement;
  const otgInitialChildren = otgBody.children.length;
  fireEvent.click(otgClearBtn);
  await waitFor(() => {
    assert.ok((otgSlot.textContent ?? "").length > 0);
  });
  assert.equal(otgBody.children.length, otgInitialChildren);

  // 2. GACOS: inline feedback slot sits on the action buttons row
  const gacosSlot = view.getByTestId("gacos-inline-feedback");
  const gacosRow = gacosSlot.parentElement as HTMLElement;
  const gacosClearBtn = view.getByTestId("gacos-clear-btn") as HTMLButtonElement;
  await waitFor(() => assert.equal(gacosClearBtn.disabled, false));
  const gacosBody = gacosRow.parentElement as HTMLElement;
  const gacosInitialChildren = gacosBody.children.length;
  fireEvent.click(gacosClearBtn);
  await waitFor(() => {
    assert.ok((gacosSlot.textContent ?? "").length > 0);
  });
  assert.equal(gacosBody.children.length, gacosInitialChildren);

  // 3. GEE: inline feedback slot shares the action buttons row
  const geeSlot = view.getByTestId("gee-inline-feedback");
  const geeActionRow = geeSlot.parentElement as HTMLElement;
  const geeBody = geeActionRow.parentElement as HTMLElement;
  const geeInitialChildren = geeBody.children.length;
  fireEvent.click(view.getByTestId("gee-auth-mode-oauth"));
  fireEvent.change(view.getByTestId("gee-project-id"), { target: { value: "proj-1" } });
  fireEvent.change(view.getByTestId("gee-secret-input"), { target: { value: "ya29.test-token" } });
  const geeVerifyBtn = await waitFor(() => {
    const btn = view.getByTestId("gee-account-verify-btn") as HTMLButtonElement;
    assert.equal(btn.disabled, false);
    return btn;
  });
  fireEvent.click(geeVerifyBtn);
  const geeMsg = await view.findByTestId("gee-feedback-msg");
  assert.equal(geeSlot.contains(geeMsg), true);
  assert.equal(geeBody.children.length, geeInitialChildren);

  // 4. Tianditu: inline feedback slot shares the Save/Clear row
  const tdtSlot = view.getByTestId("tianditu-inline-feedback");
  const tdtActionRow = tdtSlot.parentElement as HTMLElement;
  const tdtBody = tdtActionRow.parentElement as HTMLElement;
  const tdtInitialChildren = tdtBody.children.length;
  fireEvent.change(view.getByTestId("network-tianditu-token-input"), { target: { value: "token-xyz" } });
  fireEvent.click(view.getByTestId("network-tianditu-save-btn"));
  const tdtMsg = await view.findByTestId("network-tianditu-feedback");
  assert.equal(tdtSlot.contains(tdtMsg), true);
  assert.equal(tdtBody.children.length, tdtInitialChildren);
});

test("AccountsSettingsTab remounts with cached 已配置 badges synchronously (zero flash) and syncs cache on eostage:credentials-changed", async () => {
  const fixture = createAccountSettingsFixture();
  let earthdataState: "logged_in" | "credentials_missing" = "logged_in";
  let geeReady = true;
  let holdRefresh = false;
  let releaseRefresh: (() => void) | null = null;

  const waitIfHeld = async () => {
    if (!holdRefresh) return;
    await new Promise<void>((resolve) => {
      releaseRefresh = resolve;
    });
  };

  (fixture.bridge.application as any).unified = {
    accountSessionStatuses: async () => {
      await waitIfHeld();
      return [
        { provider: "cdse", state: "logged_in" },
        { provider: "earthdata", state: earthdataState },
        { provider: "bhoonidhi", state: "credentials_missing" },
        { provider: "usgs_m2m", state: "credentials_missing" },
        { provider: "mpc", state: "not_required" },
        { provider: "opentopography", state: "logged_in" },
        { provider: "gacos", state: "logged_in" },
      ];
    },
  };
  fixture.bridge.application.getNetworkSettings = async () => {
    await waitIfHeld();
    return {
      ok: true,
      proxy_enabled: false,
      proxy_url: "",
      cache_enabled: true,
      cache_dir: "",
      cache_limit_mb: 1024,
      tianditu_token: "tdt-cached-token-01",
      asf_ssl_verify: true,
    };
  };
  (fixture.bridge.application as any).openGeodataQuery = async (req: Record<string, unknown>) => {
    await waitIfHeld();
    if (req.dataset === "gee_account_status") {
      return {
        ok: true,
        configured: geeReady,
        gee_ready: geeReady,
        project_id: geeReady ? "ee-cached-proj" : "",
        auth_mode: "service_account",
        client_email: geeReady ? "svc@ee-cached-proj.iam.gserviceaccount.com" : null,
      };
    }
    return { ok: false };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const firstMount = render(<AccountsSettingsTab />);
  await waitFor(() => {
    const earthdataCard = firstMount.container.querySelector("#account-card-earthdata") as HTMLElement;
    const geeCard = firstMount.container.querySelector("#account-card-gee") as HTMLElement;
    const tdtCard = firstMount.container.querySelector("#account-card-tianditu") as HTMLElement;
    assert.ok(within(earthdataCard).getByText("已配置"));
    assert.ok(within(geeCard).getByText("已配置"));
    assert.ok(within(tdtCard).getByText("已配置"));
  });
  firstMount.unmount();

  // Hold all async refresh RPCs on remount: synchronous initial render MUST still display 已配置 (0 flash).
  holdRefresh = true;
  const secondMount = render(<AccountsSettingsTab />);
  const earthdataRemount = secondMount.container.querySelector("#account-card-earthdata") as HTMLElement;
  const cdseRemount = secondMount.container.querySelector("#account-card-cdse") as HTMLElement;
  const geeRemount = secondMount.container.querySelector("#account-card-gee") as HTMLElement;
  const tdtRemount = secondMount.container.querySelector("#account-card-tianditu") as HTMLElement;
  assert.ok(within(earthdataRemount).getByText("已配置"), "Earthdata must render 已配置 synchronously on remount without flashing 未配置");
  assert.ok(within(cdseRemount).getByText("已配置"), "CDSE must render 已配置 synchronously on remount");
  assert.ok(within(geeRemount).getByText("已配置"), "GEE must render 已配置 synchronously on remount");
  assert.ok(within(tdtRemount).getByText("已配置"), "Tianditu must render 已配置 synchronously on remount");

  holdRefresh = false;
  (releaseRefresh as (() => void) | null)?.();
  secondMount.unmount();

  // While unmounted, dispatching eostage:credentials-changed updates the module cache silently.
  earthdataState = "credentials_missing";
  geeReady = false;
  await act(async () => {
    window.dispatchEvent(new window.Event("eostage:credentials-changed"));
  });
  await waitFor(() => {
    const snap = getAccountsSettingsTabCacheSnapshot();
    assert.equal(snap.statuses.earthdata?.state, "credentials_missing");
    assert.equal(snap.geeConfigured, false);
  });

  const thirdMount = render(<AccountsSettingsTab />);
  const earthdataAfterChange = thirdMount.container.querySelector("#account-card-earthdata") as HTMLElement;
  const geeAfterChange = thirdMount.container.querySelector("#account-card-gee") as HTMLElement;
  assert.ok(within(earthdataAfterChange).getByText("未配置"));
  assert.ok(within(geeAfterChange).getByText("未配置"));
  thirdMount.unmount();

  // Explicit cache reset clears cached statuses immediately.
  resetAccountsSettingsTabCache();
  assert.deepEqual(getAccountsSettingsTabCacheSnapshot().statuses, {});
});

test("Platform-tier silent account monitoring: static local hydrates once, session/OAuth uses TTL + passive 401 refresh, and Bhoonidhi executes strictly 0 auto-probes across tab switches", async () => {
  assert.equal(getAccountMonitoringTier("tianditu"), "static_local");
  assert.equal(getAccountMonitoringTier("opentopography"), "static_local");
  assert.equal(getAccountMonitoringTier("gacos"), "static_local");
  assert.equal(getAccountMonitoringTier("earthdata"), "session_oauth");
  assert.equal(getAccountMonitoringTier("cdse"), "session_oauth");
  assert.equal(getAccountMonitoringTier("usgs_m2m"), "session_oauth");
  assert.equal(getAccountMonitoringTier("gee"), "session_oauth");
  assert.equal(getAccountMonitoringTier("bhoonidhi"), "strict_rate_limited");

  const fixture = createAccountSettingsFixture();
  fixture.values.set("gacos_email", "scientist@research.org");

  let sessionStatusesCalls = 0;
  let networkSettingsCalls = 0;
  let gacosReadCalls = 0;
  let geeStatusCalls = 0;
  let credentialStatusCalls = 0;
  let bhoonidhiProbeCalls = 0;
  let earthdataState: "logged_in" | "credentials_missing" = "logged_in";
  let geeConfiguredState = true;

  const origReadForEdit = fixture.bridge.credentials!.readForEdit.bind(fixture.bridge.credentials!);
  fixture.bridge.credentials!.readForEdit = async (field) => {
    if (field === "gacos_email") gacosReadCalls += 1;
    return origReadForEdit(field);
  };
  const origGetCredStatus = fixture.bridge.credentials!.getStatus.bind(fixture.bridge.credentials!);
  fixture.bridge.credentials!.getStatus = async () => {
    credentialStatusCalls += 1;
    return origGetCredStatus();
  };
  fixture.bridge.credentials!.checkBhoonidhiAuth = async () => {
    bhoonidhiProbeCalls += 1;
    fixture.state.checks.push("bhoonidhi");
    return { ok: true, configured: true, status: "valid", session_available: true, catalogue_verified: true };
  };

  (fixture.bridge.application as any).unified = {
    accountSessionStatuses: async () => {
      sessionStatusesCalls += 1;
      return [
        { provider: "cdse", state: "logged_in" },
        { provider: "earthdata", state: earthdataState },
        { provider: "bhoonidhi", state: "logged_in" },
        { provider: "usgs_m2m", state: "logged_in" },
        { provider: "mpc", state: "not_required" },
        { provider: "opentopography", state: "logged_in" },
        { provider: "gacos", state: "logged_in" },
      ];
    },
  };
  fixture.bridge.application.getNetworkSettings = async () => {
    networkSettingsCalls += 1;
    return {
      ok: true,
      proxy_enabled: false,
      proxy_url: "",
      cache_enabled: true,
      cache_dir: "",
      cache_limit_mb: 1024,
      tianditu_token: "static-tdt-token-01",
      asf_ssl_verify: true,
    };
  };
  (fixture.bridge.application as any).openGeodataQuery = async (req: Record<string, unknown>) => {
    if (req.dataset === "gee_account_status") {
      geeStatusCalls += 1;
      return {
        ok: true,
        configured: geeConfiguredState,
        gee_ready: geeConfiguredState,
        project_id: geeConfiguredState ? "ee-monitor-proj" : "",
        auth_mode: "service_account",
        client_email: geeConfiguredState ? "bot@ee-monitor-proj.iam.gserviceaccount.com" : null,
      };
    }
    return { ok: false };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  // 1. Startup prewarm hydrates static local + session caches once with 0 Bhoonidhi probes.
  setAccountsMonitoringTtlForTests(60_000);
  await prewarmAccountsMonitoringOnStartup();
  assert.equal(sessionStatusesCalls, 1);
  assert.equal(geeStatusCalls, 1);
  assert.equal(networkSettingsCalls, 1);
  assert.equal(gacosReadCalls, 1);
  assert.equal(bhoonidhiProbeCalls, 0);

  const renderFullTab = () =>
    render(
      <AccountsSettingsTab
        cdsePanel={<DesktopCdseAccountPanel />}
        earthdataPanel={<DesktopEarthdataAccountPanel />}
        bhoonidhiPanel={<DesktopBhoonidhiAccountPanel />}
        usgsPanel={<DesktopUsgsAccountPanel />}
      />,
    );

  // 2. Switching to AccountsSettingsTab within TTL renders frame-0 cached badges with 0 status/static RPCs and 0 Bhoonidhi probes.
  const mount1 = renderFullTab();
  assert.ok(within(mount1.container.querySelector("#account-card-tianditu") as HTMLElement).getByText("已配置"));
  assert.ok(within(mount1.container.querySelector("#account-card-gacos") as HTMLElement).getByText("已配置"));
  assert.ok(within(mount1.container.querySelector("#account-card-earthdata") as HTMLElement).getByText("已配置"));
  assert.ok(within(mount1.container.querySelector("#account-card-bhoonidhi") as HTMLElement).getByText("已配置"));
  assert.ok(within(mount1.container.querySelector("#account-card-gee") as HTMLElement).getByText("已配置"));

  // Expand Bhoonidhi panel across tab switches -> 0 checkBhoonidhiAuth auto-probes!
  const bhoonidhiCard1 = mount1.container.querySelector("#account-card-bhoonidhi") as HTMLElement;
  fireEvent.click(within(bhoonidhiCard1).getByRole("button", { name: "管理" }));
  await waitFor(() => {
    assert.equal((mount1.getByLabelText("Bhoonidhi 用户名") as HTMLInputElement).value, "fixture-user");
  });
  assert.equal(sessionStatusesCalls, 1);
  assert.equal(geeStatusCalls, 1);
  assert.equal(networkSettingsCalls, 1);
  assert.equal(gacosReadCalls, 1);
  assert.equal(credentialStatusCalls, 1);
  assert.equal(bhoonidhiProbeCalls, 0);
  mount1.unmount();

  // Remount + re-expand Bhoonidhi again within TTL: strictly 0 additional RPCs across all providers!
  const mount2 = renderFullTab();
  const bhoonidhiCard2 = mount2.container.querySelector("#account-card-bhoonidhi") as HTMLElement;
  fireEvent.click(within(bhoonidhiCard2).getByRole("button", { name: "管理" }));
  assert.equal((mount2.getByLabelText("Bhoonidhi 用户名") as HTMLInputElement).value, "fixture-user");
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(sessionStatusesCalls, 1);
  assert.equal(geeStatusCalls, 1);
  assert.equal(networkSettingsCalls, 1);
  assert.equal(gacosReadCalls, 1);
  assert.equal(credentialStatusCalls, 1);
  assert.equal(bhoonidhiProbeCalls, 0);
  mount2.unmount();

  // 3. Session/OAuth TTL expiry refreshes session/GEE silently on next mount, while static local & Bhoonidhi stay at 0 extra probes.
  setAccountsMonitoringTtlForTests(1);
  await new Promise((resolve) => setTimeout(resolve, 15));
  const mount3 = renderFullTab();
  await waitFor(() => {
    assert.equal(sessionStatusesCalls, 2);
    assert.equal(geeStatusCalls, 2);
  });
  assert.equal(networkSettingsCalls, 1, "static local Tianditu must not re-fetch on session TTL expiry");
  assert.equal(gacosReadCalls, 1, "static local GACOS email must not re-fetch on session TTL expiry");
  assert.equal(bhoonidhiProbeCalls, 0, "Bhoonidhi must never auto-probe on TTL expiry");
  setAccountsMonitoringTtlForTests(60_000);

  // 4. Passive 401 on Earthdata triggers silent session refresh without blocking UI; passive 401 on Bhoonidhi updates passive badge with 0 network probes.
  earthdataState = "credentials_missing";
  await act(async () => {
    notifyAccountAuthInvalidated("earthdata");
  });
  await waitFor(() => {
    assert.equal(sessionStatusesCalls, 3);
    assert.ok(within(mount3.container.querySelector("#account-card-earthdata") as HTMLElement).getByText("未配置"));
  });
  assert.equal(geeStatusCalls, 2, "Earthdata passive 401 must not redundantly poll GEE");
  assert.equal(bhoonidhiProbeCalls, 0);

  await act(async () => {
    notifyAccountAuthInvalidated("bhoonidhi");
  });
  assert.ok(mount3.queryByTestId("account-passive-auth-warning-bhoonidhi") !== null);
  assert.equal(sessionStatusesCalls, 3, "Bhoonidhi passive failure must NOT trigger background status polling");
  assert.equal(bhoonidhiProbeCalls, 0, "Bhoonidhi passive failure must NOT trigger checkBhoonidhiAuth");

  // Passive search/download success clears Bhoonidhi passive warning with 0 probes.
  await act(async () => {
    notifyAccountPassiveAuthOutcome("bhoonidhi", "auth_ok");
  });
  assert.equal(mount3.queryByTestId("account-passive-auth-warning-bhoonidhi"), null);
  assert.equal(bhoonidhiProbeCalls, 0);

  // 5. Only an explicit manual click on Bhoonidhi Verify calls checkBhoonidhiAuth once.
  const bhoonidhiCard3 = mount3.container.querySelector("#account-card-bhoonidhi") as HTMLElement;
  fireEvent.click(within(bhoonidhiCard3).getByRole("button", { name: "管理" }));
  const manualVerifyBtn = await waitFor(() => {
    const btn = within(bhoonidhiCard3).getByRole("button", { name: /登录|Sign in/ }) as HTMLButtonElement;
    assert.equal(btn.disabled, false);
    return btn;
  });
  fireEvent.click(manualVerifyBtn);
  await waitFor(() => {
    assert.equal(bhoonidhiProbeCalls, 1);
  });

  // 6. Scoped eostage:credentials-changed for another platform MUST NOT clear Bhoonidhi passive yellow warning;
  // only accountId === "bhoonidhi" (or an unscoped global reset event) clears it.
  await act(async () => {
    notifyAccountAuthInvalidated("bhoonidhi");
  });
  assert.ok(mount3.queryByTestId("account-passive-auth-warning-bhoonidhi") !== null);

  const statusesBeforeScoped = sessionStatusesCalls;
  await act(async () => {
    window.dispatchEvent(
      new window.CustomEvent("eostage:credentials-changed", {
        detail: { accountId: "earthdata" },
      }),
    );
    window.dispatchEvent(
      new window.CustomEvent("eostage:credentials-changed", {
        detail: { accountId: "gee" },
      }),
    );
    window.dispatchEvent(
      new window.CustomEvent("eostage:credentials-changed", {
        detail: { accountId: "tianditu" },
      }),
    );
  });
  await waitFor(() => {
    assert.equal(sessionStatusesCalls, statusesBeforeScoped + 1);
  });
  assert.equal(bhoonidhiProbeCalls, 1, "scoped credentials-changed on other accounts must never probe Bhoonidhi");
  assert.ok(
    mount3.queryByTestId("account-passive-auth-warning-bhoonidhi") !== null,
    "saving credentials on earthdata/gee/tianditu must preserve Bhoonidhi passiveAuthFailed yellow badge",
  );

  // Scoped event for bhoonidhi itself clears Bhoonidhi passiveAuthFailed.
  await act(async () => {
    window.dispatchEvent(
      new window.CustomEvent("eostage:credentials-changed", {
        detail: { accountId: "bhoonidhi" },
      }),
    );
  });
  assert.equal(mount3.queryByTestId("account-passive-auth-warning-bhoonidhi"), null);

  // Re-flag Bhoonidhi and verify unscoped legacy eostage:credentials-changed clears all as fallback.
  await act(async () => {
    notifyAccountAuthInvalidated("bhoonidhi");
  });
  assert.ok(mount3.queryByTestId("account-passive-auth-warning-bhoonidhi") !== null);
  await act(async () => {
    window.dispatchEvent(new window.Event("eostage:credentials-changed"));
  });
  assert.equal(mount3.queryByTestId("account-passive-auth-warning-bhoonidhi"), null);
});

test("forced GEE refreshes after save/clear discard stale in-flight status responses and run a fresh post-mutation status fetch", async () => {
  const fixture = createAccountSettingsFixture();
  setAccountsMonitoringTtlForTests(300_000);

  let backendConfigured = false;
  let backendProjectId = "";
  let backendAuthMode: "service_account" | "oauth_token" = "service_account";
  let backendClientEmail: string | null = null;
  let geeStatusCallCount = 0;

  const pendingStatusResolvers: Array<() => void> = [];
  let holdNextStatus = true;

  (fixture.bridge.application as any).openGeodataQuery = async (req: Record<string, unknown>) => {
    if (req.dataset === "gee_account_status") {
      geeStatusCallCount += 1;
      const snapshotAtRequestStart = {
        ok: true,
        configured: backendConfigured,
        gee_ready: backendConfigured,
        has_secret: backendConfigured,
        project_id: backendProjectId,
        auth_mode: backendAuthMode,
        client_email: backendClientEmail,
      };
      if (holdNextStatus) {
        holdNextStatus = false;
        await new Promise<void>((resolve) => {
          pendingStatusResolvers.push(resolve);
        });
      }
      return snapshotAtRequestStart;
    }
    if (req.dataset === "gee_account_save") {
      backendConfigured = true;
      backendProjectId = String(req.code ?? "");
      backendAuthMode = req.keyword === "oauth_token" ? "oauth_token" : "service_account";
      backendClientEmail =
        backendAuthMode === "service_account"
          ? `bot@${backendProjectId}.iam.gserviceaccount.com`
          : null;
      return {
        ok: true,
        configured: true,
        gee_ready: true,
        project_id: backendProjectId,
        auth_mode: backendAuthMode,
        client_email: backendClientEmail,
      };
    }
    if (req.dataset === "gee_account_clear") {
      backendConfigured = false;
      backendProjectId = "";
      backendClientEmail = null;
      return { ok: true, configured: false };
    }
    if (req.dataset === "gee_quota_status") {
      return { ok: false };
    }
    return { ok: true };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  // 1. Mount starts initial gee_account_status #1 (captured unconfigured snapshot) and holds it in-flight.
  const view = render(<AccountsSettingsTab />);
  await waitFor(() => {
    assert.equal(geeStatusCallCount, 1);
    assert.equal(pendingStatusResolvers.length, 1);
  });

  // 2. While pre-save status #1 is still pending, user saves new GEE credentials.
  fireEvent.click(view.getByTestId("gee-account-expand-btn"));
  fireEvent.click(view.getByTestId("gee-auth-mode-oauth"));
  fireEvent.change(view.getByTestId("gee-project-id"), {
    target: { value: "ee-post-save-winner" },
  });
  fireEvent.change(view.getByTestId("gee-secret-input"), {
    target: { value: "synthetic-oauth-token-after-save" },
  });
  fireEvent.click(view.getByTestId("gee-account-save-btn"));

  const geeCard = view.container.querySelector("#account-card-gee") as HTMLElement;
  await waitFor(() => {
    assert.ok(within(geeCard).getByText("已配置"));
  });

  // 3. Now let stale pre-save status #1 (configured: false) settle AFTER save completed:
  //    stale snapshot must be discarded and a fresh post-save gee_account_status #2 must run and win.
  await act(async () => {
    pendingStatusResolvers.shift()?.();
  });

  await waitFor(() => {
    assert.equal(geeStatusCallCount, 2, "must issue a post-save gee_account_status request after stale in-flight settles");
  });
  assert.ok(within(geeCard).getByText("已配置"));
  assert.equal((view.getByTestId("gee-project-id") as HTMLInputElement).value, "ee-post-save-winner");
  assert.equal(getAccountsSettingsTabCacheSnapshot().geeConfigured, true);
  assert.equal(getAccountsSettingsTabCacheSnapshot().geeProjectId, "ee-post-save-winner");
  assert.equal(getAccountsSettingsTabCacheSnapshot().geeAuthMode, "oauth_token");

  // 4. Repeat for Clear while a pre-clear status request (captured configured: true) is held in-flight!
  holdNextStatus = true;
  await act(async () => {
    notifyAccountAuthInvalidated("gee");
  });
  await waitFor(() => {
    assert.equal(geeStatusCallCount, 3);
    assert.equal(pendingStatusResolvers.length, 1);
  });

  fireEvent.click(view.getByTestId("gee-account-clear-btn"));
  await waitFor(() => {
    assert.ok(within(geeCard).getByText("未配置"));
  });

  // Stale pre-clear status #3 (configured: true) settles AFTER clear -> must not resurrect configured state;
  // post-clear status #4 runs and confirms configured: false.
  await act(async () => {
    pendingStatusResolvers.shift()?.();
  });
  await waitFor(() => {
    assert.equal(geeStatusCallCount, 4);
  });
  assert.ok(within(geeCard).getByText("未配置"));
  assert.equal(getAccountsSettingsTabCacheSnapshot().geeConfigured, false);
  assert.equal(getAccountsSettingsTabCacheSnapshot().geeProjectId, "");
});

test("passive auth failure or status refresh for unrelated accounts preserves in-progress GEE project ID and auth mode edits", async () => {
  const fixture = createAccountSettingsFixture();
  let earthdataState: "logged_in" | "credentials_missing" = "logged_in";
  let sessionStatusesCalls = 0;
  const savedGeeRequests: Record<string, unknown>[] = [];

  (fixture.bridge.application as any).unified = {
    accountSessionStatuses: async () => {
      sessionStatusesCalls += 1;
      return [
        { provider: "cdse", state: "logged_in" },
        { provider: "earthdata", state: earthdataState },
        { provider: "bhoonidhi", state: "credentials_missing" },
        { provider: "usgs_m2m", state: "credentials_missing" },
        { provider: "mpc", state: "not_required" },
        { provider: "opentopography", state: "credentials_missing" },
        { provider: "gacos", state: "credentials_missing" },
      ];
    },
  };
  (fixture.bridge.application as any).openGeodataQuery = async (req: Record<string, unknown>) => {
    if (req.dataset === "gee_account_status") {
      return {
        ok: true,
        configured: true,
        gee_ready: true,
        has_secret: true,
        project_id: "ee-persisted-old",
        auth_mode: "service_account",
        client_email: "old-sa@ee-persisted-old.iam.gserviceaccount.com",
      };
    }
    if (req.dataset === "gee_account_save") {
      savedGeeRequests.push(req);
      return {
        ok: true,
        configured: true,
        gee_ready: true,
        project_id: req.code,
        auth_mode: req.keyword,
        client_email: null,
      };
    }
    if (req.dataset === "gee_quota_status") {
      return { ok: false };
    }
    return { ok: true };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(<AccountsSettingsTab />);
  const earthdataCard = view.container.querySelector("#account-card-earthdata") as HTMLElement;
  await waitFor(() => {
    assert.ok(within(earthdataCard).getByText("已配置"));
  });

  // Expand GEE card and verify initial persisted values hydrated.
  fireEvent.click(view.getByTestId("gee-account-expand-btn"));
  const projectInput = view.getByTestId("gee-project-id") as HTMLInputElement;
  const oauthModeBtn = view.getByTestId("gee-auth-mode-oauth");
  const secretInput = view.getByTestId("gee-secret-input") as HTMLTextAreaElement;
  await waitFor(() => {
    assert.equal(projectInput.value, "ee-persisted-old");
  });

  // User edits GEE Project ID, switches Auth Mode to OAuth Token, and enters a new token.
  fireEvent.change(projectInput, { target: { value: "ee-edited-in-progress" } });
  fireEvent.click(oauthModeBtn);
  fireEvent.change(secretInput, { target: { value: "synthetic-oauth-draft-token-42" } });
  assert.equal(projectInput.value, "ee-edited-in-progress");
  assert.ok(oauthModeBtn.className.includes("font-semibold"));

  // While user is mid-edit, Earthdata experiences a passive 401 auth failure -> triggers loadStatuses(true).
  earthdataState = "credentials_missing";
  const statusesBefore = sessionStatusesCalls;
  await act(async () => {
    notifyAccountAuthInvalidated("earthdata");
  });
  await waitFor(() => {
    assert.equal(sessionStatusesCalls, statusesBefore + 1);
    assert.ok(within(earthdataCard).getByText("未配置"));
  });

  // GEE dirty form edits MUST remain completely intact (not reset to ee-persisted-old / service_account).
  assert.equal(projectInput.value, "ee-edited-in-progress");
  assert.ok(oauthModeBtn.className.includes("font-semibold"));
  assert.equal(secretInput.value, "synthetic-oauth-draft-token-42");

  // Submitting Save sends the consistent edited project ID, auth mode, and secret.
  fireEvent.click(view.getByTestId("gee-account-save-btn"));
  await waitFor(() => {
    assert.equal(savedGeeRequests.length, 1);
  });
  assert.equal(savedGeeRequests[0]!.code, "ee-edited-in-progress");
  assert.equal(savedGeeRequests[0]!.keyword, "oauth_token");
  assert.equal(savedGeeRequests[0]!.sql, "synthetic-oauth-draft-token-42");
});

test("OpenTopography & GACOS expose explicit Save buttons, validate GACOS email before auto-saving, flush pending draft on unmount, and localize zh-CN labels", async () => {
  const fixture = createAccountSettingsFixture();
  const savedOtgKeys: string[] = [];
  const savedGacosEmails: string[] = [];
  fixture.bridge.credentials!.saveOpentopographyKey = async (key: string) => {
    savedOtgKeys.push(key);
    fixture.values.set("opentopography_key", key);
    return { ok: true };
  };
  fixture.bridge.credentials!.saveGacosEmail = async (email: string) => {
    savedGacosEmails.push(email);
    fixture.values.set("gacos_email", email);
    return { ok: true };
  };
  registerTestDesktopShellBridge(fixture.bridge);

  const view = render(<AccountsSettingsTab />);

  // Expand OpenTopography, GACOS, and GEE cards
  const otgCard = view.container.querySelector("#account-card-opentopography") as HTMLElement;
  fireEvent.click(otgCard.querySelector("button") as HTMLButtonElement);
  const gacosCard = view.container.querySelector("#account-card-gacos") as HTMLElement;
  fireEvent.click(gacosCard.querySelector("button") as HTMLButtonElement);
  fireEvent.click(view.getByTestId("gee-account-expand-btn"));

  // Localized zh-CN field labels (zero hardcoded English API Key / Project ID leaks)
  assert.ok(within(otgCard).getByText("API 密钥"));
  assert.equal(within(otgCard).queryByText("API Key"), null);
  assert.ok(view.getByText("Google Cloud / Earth Engine 项目 ID"));
  assert.equal(view.queryByText("Google Cloud / Earth Engine Project ID"), null);

  // Explicit Save button on OpenTopography saves immediately with feedback
  const otgInput = otgCard.querySelector("#opentopography-key") as HTMLInputElement;
  fireEvent.change(otgInput, { target: { value: "otg-key-explicit-123" } });
  const otgSaveBtn = view.getByTestId("opentopography-save-btn") as HTMLButtonElement;
  assert.equal(otgSaveBtn.disabled, false);
  fireEvent.click(otgSaveBtn);
  await waitFor(() => {
    assert.deepEqual(savedOtgKeys, ["otg-key-explicit-123"]);
    assert.ok((view.getByTestId("opentopography-inline-feedback").textContent || "").includes("已保存"));
  });

  // GACOS rejects mid-keystroke invalid email (no invalid auto-save; explicit Save shows error)
  const gacosInput = gacosCard.querySelector("#gacos-email") as HTMLInputElement;
  fireEvent.change(gacosInput, { target: { value: "incomplete-email@" } });
  await new Promise((r) => setTimeout(r, 700));
  assert.deepEqual(savedGacosEmails, [], "mid-keystroke invalid GACOS email must NOT fire saveGacosEmail");

  fireEvent.click(view.getByTestId("gacos-save-btn"));
  await waitFor(() => {
    assert.ok((view.getByTestId("gacos-inline-feedback").textContent || "").includes("有效的电子邮箱"));
  });
  assert.deepEqual(savedGacosEmails, []);

  // Valid GACOS email saves cleanly via explicit Save button
  fireEvent.change(gacosInput, { target: { value: "researcher@geo.edu.cn" } });
  fireEvent.click(view.getByTestId("gacos-save-btn"));
  await waitFor(() => {
    assert.deepEqual(savedGacosEmails, ["researcher@geo.edu.cn"]);
    assert.ok((view.getByTestId("gacos-inline-feedback").textContent || "").includes("已保存"));
  });

  // Unmount (e.g., pressing Esc within 600ms of pasting a new OpenTopography key) flushes pending draft!
  fireEvent.change(otgInput, { target: { value: "otg-key-flushed-on-esc" } });
  assert.equal(savedOtgKeys.length, 1);
  view.unmount();
  await waitFor(() => {
    assert.deepEqual(savedOtgKeys, ["otg-key-explicit-123", "otg-key-flushed-on-esc"]);
  });
});

test("blurring GACOS email before unmount still executes onSaved, refreshes snapshot cache, and dispatches credentials-changed", async () => {
  const fixture = createAccountSettingsFixture();
  let resolveGacosSave: ((value: { ok: boolean }) => void) | null = null;
  const savedEmails: string[] = [];
  fixture.bridge.credentials!.saveGacosEmail = (email: string) =>
    new Promise((resolve) => {
      savedEmails.push(email);
      fixture.values.set("gacos_email", email);
      resolveGacosSave = resolve;
    });
  registerTestDesktopShellBridge(fixture.bridge);

  const changedAccounts: string[] = [];
  const onChanged = (event: Event) => {
    const detail = (event as CustomEvent<{ accountId?: string }>).detail;
    if (detail?.accountId) changedAccounts.push(detail.accountId);
  };
  window.addEventListener("eostage:credentials-changed", onChanged);
  try {
    const view = render(<AccountsSettingsTab />);
    const gacosCard = view.container.querySelector("#account-card-gacos") as HTMLElement;
    fireEvent.click(gacosCard.querySelector("button") as HTMLButtonElement);
    const gacosInput = gacosCard.querySelector("#gacos-email") as HTMLInputElement;

    // Type a valid email and blur to start an in-flight saveNow()
    fireEvent.change(gacosInput, { target: { value: "blur-race@geo.edu.cn" } });
    fireEvent.blur(gacosInput);
    await waitFor(() => {
      assert.deepEqual(savedEmails, ["blur-race@geo.edu.cn"]);
      assert.ok(resolveGacosSave !== null);
    });

    // Immediately unmount (e.g., user hits Esc while IPC save is still in flight)
    view.unmount();

    // Now resolve the in-flight save IPC after unmount
    resolveGacosSave!({ ok: true });
    await waitFor(() => {
      assert.ok(
        changedAccounts.includes("gacos"),
        "onSaved must still dispatch eostage:credentials-changed when save finishes after unmount",
      );
    });

    // Remounting AccountsSettingsTab immediately reflects the saved GACOS email from cache
    const remounted = render(<AccountsSettingsTab />);
    const remountedGacosCard = remounted.container.querySelector("#account-card-gacos") as HTMLElement;
    fireEvent.click(remountedGacosCard.querySelector("button") as HTMLButtonElement);
    const remountedInput = remountedGacosCard.querySelector("#gacos-email") as HTMLInputElement;
    await waitFor(() => {
      assert.equal(remountedInput.value, "blur-race@geo.edu.cn");
    });
  } finally {
    window.removeEventListener("eostage:credentials-changed", onChanged);
  }
});
