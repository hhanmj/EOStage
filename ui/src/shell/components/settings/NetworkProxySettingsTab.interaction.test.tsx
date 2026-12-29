import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { act } from "react";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopShellBridge,
} from "@/lib/desktopShellBridge";
import {
  clearLastKnownNetworkSettingsForTests,
} from "@/lib/bridge";
const hooks = registerHooks({
  load(url, context, nextLoad) {
    if (url.endsWith("/NetworkProxySettingsTab.tsx")) {
      const source = `const import_meta = { env: { DEV: false } };\n${readFileSync(fileURLToPath(url), "utf8").replaceAll("import.meta.env", "import_meta.env")}`;
      return { format: "module", shortCircuit: true, source: transformSync(source, { loader: "tsx", format: "esm" }).code };
    }
    return nextLoad(url, context);
  },
});
const { NetworkProxySettingsTab: ProxiedNetworkProxySettingsTab } = await import("./NetworkProxySettingsTab");
hooks.deregister();

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  clearLastKnownNetworkSettingsForTests();
});

const directSettings = {
  proxy_enabled: false,
  proxy_url: "",
  cache_enabled: true,
  cache_dir: "fixture-cache",
  cache_limit_mb: 1024,
  tianditu_token: "",
  asf_ssl_verify: true,
};

test("saved Direct mode is the first render after re-entry from another page", async () => {
  let persisted = { ...directSettings, proxy_enabled: true };
  let saveCount = 0;
  const application = {
    getNetworkSettings: async (): Promise<typeof directSettings> => persisted,
    saveNetworkSettings: async (settings: typeof directSettings) => {
      saveCount += 1;
      persisted = settings;
      return settings;
    },
  };
  registerTestDesktopShellBridge({
    kind: "tauri",
    application,
  } as unknown as DesktopShellBridge);

  const first = render(<ProxiedNetworkProxySettingsTab />);
  await waitFor(() => {
    assert.equal((first.container.querySelector('input[value="system"]') as HTMLInputElement).checked, true);
  });
  assert.match(first.container.textContent || "", /活动任务会在下一个安全边界自动采用/);
  fireEvent.click(first.container.querySelector('input[value="direct"]') as HTMLInputElement);
  await waitFor(() => {
    assert.equal(saveCount, 1);
    assert.equal((first.container.querySelector('input[value="direct"]') as HTMLInputElement).checked, true);
  });
  first.unmount();

  let resolveRead!: (value: typeof directSettings) => void;
  const pendingRead = new Promise<typeof directSettings>((resolve) => { resolveRead = resolve; });
  application.getNetworkSettings = () => pendingRead;
  registerTestDesktopShellBridge({
    kind: "tauri",
    application,
  } as unknown as DesktopShellBridge);

  const second = render(<ProxiedNetworkProxySettingsTab />);
  assert.equal((second.container.querySelector('input[value="direct"]') as HTMLInputElement).checked, true);
  assert.equal((second.container.querySelector('input[value="system"]') as HTMLInputElement).checked, false);

  await act(async () => {
    resolveRead(persisted);
    await pendingRead;
  });
  await waitFor(() => {
    assert.equal((second.container.querySelector('input[value="direct"]') as HTMLInputElement).checked, true);
  });
});

test("per-channel routing renders all 10 unified channels with subtitles, inline probe, clickable portal links, no default-proxy badge, and selective override + reset", async () => {
  let persisted: Record<string, unknown> = {
    ...directSettings,
    global_mode: "direct",
  };
  const savedPayloads: Record<string, unknown>[] = [];
  const openedSites: string[] = [];
  let probeCalled = 0;
  const hfSite = "https://" + "huggingface.co/";
  const application = {
    getNetworkSettings: async () => ({ ...persisted }),
    saveNetworkSettings: async (settings: Record<string, unknown>) => {
      savedPayloads.push(settings);
      persisted = { ...settings };
      return settings;
    },
    openExternalUrl: async (url: string) => {
      openedSites.push(url);
      return { ok: true, url };
    },
    probeProviderConnectivity: async () => {
      probeCalled += 1;
      return [
        { id: "cdse", site: "https://dataspace.copernicus.eu/", ok: true, latency_ms: 412, http_status: 200, error_code: "http_reached" },
        { id: "earthdata", site: "https://search.asf.alaska.edu/", ok: true, latency_ms: 510, http_status: 200, error_code: "http_reached" },
        { id: "bhoonidhi", site: "https://bhoonidhi.nrsc.gov.in/", ok: true, latency_ms: 620, http_status: 200, error_code: "http_reached" },
        { id: "usgs_m2m", site: "https://earthexplorer.usgs.gov/", ok: true, latency_ms: 330, http_status: 200, error_code: "http_reached" },
        { id: "mpc", site: "https://planetarycomputer.microsoft.com/", ok: true, latency_ms: 295, http_status: 200, error_code: "http_reached" },
        { id: "opentopography", site: "https://portal.opentopography.org/", ok: true, latency_ms: 480, http_status: 200, error_code: "http_reached" },
        { id: "gee", site: "https://earthengine.google.com/", ok: true, latency_ms: 210, http_status: 200, error_code: "http_reached" },
        { id: "gacos", site: "http://www.gacos.net/", ok: true, latency_ms: 650, http_status: 200, error_code: "http_reached" },
        { id: "comet_licsar", site: "https://comet.nerc.ac.uk/COMET-LiCS-portal/", ok: true, latency_ms: 715, http_status: 200, error_code: "http_reached" },
        { id: "public_data", site: hfSite, ok: true, latency_ms: 260, http_status: 200, error_code: "http_reached" },
      ];
    },
  };
  registerTestDesktopShellBridge({
    kind: "tauri",
    application,
  } as unknown as DesktopShellBridge);

  const view = render(<ProxiedNetworkProxySettingsTab />);
  await waitFor(() => {
    assert.ok(view.getByTestId("network-channel-row-gee"));
    assert.ok(view.getByTestId("network-channel-row-public_data"));
    assert.ok(view.getByTestId("network-channel-row-comet_licsar"));
    assert.match(view.getByTestId("network-channel-subtitle-gee").textContent || "", /GEM-15/);
    assert.match(view.getByTestId("network-channel-subtitle-public_data").textContent || "", /FABDEM/);
    assert.match(view.getByTestId("network-channel-subtitle-mpc").textContent || "", /Sentinel-2/);
    assert.equal(view.queryByTestId("network-channel-default-badge-gee"), null);
    assert.equal(view.queryByTestId("network-channel-default-badge-bhoonidhi"), null);
    assert.equal(view.queryByText("默认走代理"), null);
    assert.equal(view.queryByTestId("network-probe-row-gee"), null);
    assert.match(view.getByTestId("network-channel-effective-gee").textContent || "", /系统代理/);
    assert.match(view.getByTestId("network-channel-effective-public_data").textContent || "", /系统代理/);
    assert.match(view.getByTestId("network-channel-effective-earthdata").textContent || "", /直连/);
    assert.match(view.getByTestId("network-channel-effective-comet_licsar").textContent || "", /系统代理/);
  });

  // External portal link on channel row opens official site cleanly
  fireEvent.click(view.getByTestId("network-channel-link-comet_licsar"));
  await waitFor(() => {
    assert.deepEqual(openedSites, ["https://comet.nerc.ac.uk/COMET-LiCS-portal/"]);
  });

  // Header "测试连接" button runs connectivity probe and shows inline latency + timestamp for all 10 channels
  fireEvent.click(view.getByTestId("network-test-connection"));
  await waitFor(() => {
    assert.equal(probeCalled, 1);
    assert.match(view.getByTestId("network-probe-status-comet_licsar").textContent || "", /715 ms/);
    assert.match(view.getByTestId("network-probe-status-dem").textContent || "", /480 ms/);
    assert.match(view.getByTestId("network-probe-status-public_data").textContent || "", /260 ms/);
    assert.ok(view.getByTestId("network-probe-timestamp"));
  });

  // Configure manual port 7897 while global_mode stays direct, then set GEE and COMET-LiCSAR to manual
  const portInput = view.container.querySelector("#network-proxy-port") as HTMLInputElement;
  fireEvent.change(portInput, { target: { value: "7897" } });
  fireEvent.blur(portInput);
  await waitFor(() => {
    assert.equal(savedPayloads.length, 1);
    assert.equal(savedPayloads[0]!.proxy_url, "http://127.0.0.1:7897");
    assert.equal(savedPayloads[0]!.global_mode, "direct");
  });

  // Open COMET-LiCSAR channel SpSelect and select "手动代理"
  const licsarTrigger = view.getByTestId("network-channel-select-comet_licsar");
  fireEvent.click(licsarTrigger);
  const manualOpt = await view.findByRole("option", { name: "手动代理" });
  fireEvent.click(manualOpt);
  await waitFor(() => {
    assert.equal(savedPayloads.length, 2);
    const overrides = savedPayloads[1]!.source_overrides as Record<string, string>;
    assert.equal(overrides.comet_licsar, "manual");
    assert.equal(overrides.gee, "system");
    assert.equal(overrides.bhoonidhi, "system");
    assert.equal(overrides.earthdata, "follow_global");
    assert.equal(savedPayloads[1]!.global_mode, "direct");
    assert.equal(savedPayloads[1]!.proxy_enabled, false);
    assert.equal(savedPayloads[1]!.proxy_url, "http://127.0.0.1:7897");
  });

  // Click reset to defaults
  fireEvent.click(view.getByTestId("network-reset-channel-defaults"));
  await waitFor(() => {
    assert.equal(savedPayloads.length, 3);
    const overrides = savedPayloads[2]!.source_overrides as Record<string, string>;
    assert.equal(overrides.gee, "system");
    assert.equal(overrides.bhoonidhi, "system");
    assert.equal(overrides.earthdata, "follow_global");
    assert.equal(overrides.comet_licsar, "system");
    assert.equal(savedPayloads[2]!.global_mode, "direct");
  });
});

test("preserves https proxy scheme across edits and rejects port 0 on blur", async () => {
  let persisted: Record<string, unknown> = {
    ...directSettings,
    global_mode: "direct",
    proxy_enabled: false,
    proxy_url: "https://proxy.example:8443",
    source_overrides: {
      gee: "manual",
      bhoonidhi: "system",
      earthdata: "follow_global",
      cdse: "follow_global",
      usgs_m2m: "follow_global",
      dem: "follow_global",
      gacos: "follow_global",
      mpc: "follow_global",
      comet_licsar: "follow_global",
    },
  };
  const savedPayloads: Record<string, unknown>[] = [];
  const application = {
    getNetworkSettings: async () => ({ ...persisted }),
    saveNetworkSettings: async (settings: Record<string, unknown>) => {
      savedPayloads.push(settings);
      persisted = { ...settings };
      return settings;
    },
  };
  registerTestDesktopShellBridge({
    kind: "tauri",
    application,
  } as unknown as DesktopShellBridge);

  const view = render(<ProxiedNetworkProxySettingsTab />);
  const hostInput = view.container.querySelector("#network-proxy-host") as HTMLInputElement;
  const portInput = view.container.querySelector("#network-proxy-port") as HTMLInputElement;
  await waitFor(() => {
    assert.equal(hostInput.value, "proxy.example");
    assert.equal(portInput.value, "8443");
  });

  // Changing port preserves `https://` scheme instead of downgrading to `http://`
  fireEvent.change(portInput, { target: { value: "9443" } });
  fireEvent.blur(portInput);
  await waitFor(() => {
    assert.equal(savedPayloads.length, 1);
    assert.equal(savedPayloads[0]!.proxy_url, "https://proxy.example:9443");
  });

  // Entering port 0 shows validation error and does not save invalid `:0`
  fireEvent.change(portInput, { target: { value: "0" } });
  fireEvent.blur(portInput);
  await waitFor(() => {
    assert.match(view.container.textContent || "", /1 至 65535|between 1 and 65535/);
  });
  assert.equal(savedPayloads.length, 1);

  // Entering socks5:// host rejects consistently with clear HTTP/HTTPS protocol guidance
  fireEvent.change(portInput, { target: { value: "1080" } });
  fireEvent.change(hostInput, { target: { value: "socks5://127.0.0.1" } });
  fireEvent.blur(hostInput);
  await waitFor(() => {
    assert.match(
      view.container.textContent || "",
      /仅支持 http:\/\/ 或 https:\/\/ 代理协议|Only http:\/\/ or https:\/\//,
    );
  });
  assert.equal(savedPayloads.length, 1);
});

test("invalidates stale probe results on route change/reset, discards late in-flight probe responses, and awaits in-flight save before probing", async () => {
  let persisted: Record<string, unknown> = {
    ...directSettings,
    global_mode: "direct",
  };
  let resolvePendingSave: (() => void) | null = null;
  let holdNextSave = false;
  let probeCalls = 0;
  let resolveDelayedProbe: ((results: Record<string, unknown>[]) => void) | null = null;
  const callOrder: string[] = [];

  const application = {
    getNetworkSettings: async () => ({ ...persisted }),
    saveNetworkSettings: async (settings: Record<string, unknown>) => {
      callOrder.push("save:start");
      if (holdNextSave) {
        await new Promise<void>((resolve) => {
          resolvePendingSave = resolve;
        });
      }
      persisted = { ...settings };
      callOrder.push("save:done");
      return settings;
    },
    probeProviderConnectivity: async () => {
      probeCalls += 1;
      callOrder.push(`probe:${probeCalls}`);
      if (probeCalls === 2) {
        return await new Promise<Record<string, unknown>[]>((resolve) => {
          resolveDelayedProbe = resolve;
        });
      }
      return [
        { id: "cdse", site: "https://dataspace.copernicus.eu/", ok: true, latency_ms: probeCalls === 1 ? 111 : 333, http_status: 200, error_code: "http_reached" },
      ];
    },
  };
  registerTestDesktopShellBridge({
    kind: "tauri",
    application,
  } as unknown as DesktopShellBridge);

  const view = render(<ProxiedNetworkProxySettingsTab />);
  await waitFor(() => {
    assert.ok(view.getByTestId("network-channel-row-cdse"));
  });

  // 1. Initial probe succeeds and shows latency; changing a channel route immediately clears stale latency & timestamp
  fireEvent.click(view.getByTestId("network-test-connection"));
  await waitFor(() => {
    assert.match(view.getByTestId("network-probe-status-cdse").textContent || "", /111 ms/);
    assert.ok(view.getByTestId("network-probe-timestamp"));
  });

  fireEvent.click(view.getByTestId("network-channel-select-cdse"));
  fireEvent.click(await view.findByRole("option", { name: "系统代理" }));
  await waitFor(() => {
    assert.match(view.getByTestId("network-probe-status-cdse").textContent || "", /未探测/);
    assert.equal(view.queryByTestId("network-probe-timestamp"), null);
  });

  // 2. Start a delayed probe, reset defaults mid-flight, then resolve the obsolete probe -> discarded & not stuck loading
  fireEvent.click(view.getByTestId("network-test-connection"));
  await waitFor(() => {
    assert.equal(probeCalls, 2);
    assert.ok(resolveDelayedProbe !== null);
    assert.equal((view.getByTestId("network-test-connection") as HTMLButtonElement).disabled, true);
  });

  fireEvent.click(view.getByTestId("network-reset-channel-defaults"));
  await waitFor(() => {
    assert.equal((view.getByTestId("network-test-connection") as HTMLButtonElement).disabled, false);
    assert.match(view.getByTestId("network-probe-status-cdse").textContent || "", /未探测/);
  });

  await act(async () => {
    resolveDelayedProbe!([
      { id: "cdse", site: "https://dataspace.copernicus.eu/", ok: true, latency_ms: 999, http_status: 200, error_code: "http_reached" },
    ]);
    await Promise.resolve();
  });
  assert.match(view.getByTestId("network-probe-status-cdse").textContent || "", /未探测/);
  assert.equal(view.queryByTestId("network-probe-timestamp"), null);
  assert.equal((view.getByTestId("network-test-connection") as HTMLButtonElement).disabled, false);

  // 3. Clicking "测试连接" while a save is still in flight awaits the save BEFORE invoking probeProviderConnectivity
  callOrder.length = 0;
  holdNextSave = true;
  fireEvent.click(view.getByTestId("network-channel-select-cdse"));
  fireEvent.click(await view.findByRole("option", { name: "手动代理" }));
  await waitFor(() => {
    assert.ok(resolvePendingSave !== null);
  });

  fireEvent.click(view.getByTestId("network-test-connection"));
  await Promise.resolve();
  assert.equal(probeCalls, 2, "probe RPC must wait until in-flight save completes");

  await act(async () => {
    holdNextSave = false;
    resolvePendingSave!();
  });

  await waitFor(() => {
    assert.equal(probeCalls, 3);
    assert.match(view.getByTestId("network-probe-status-cdse").textContent || "", /333 ms/);
  });
  assert.deepEqual(callOrder, ["save:start", "save:done", "probe:3"]);
});

test("blocks Test Connection and preserves error feedback on invalid port 0 or rejected save RPC", async () => {
  let persisted: Record<string, unknown> = {
    ...directSettings,
    global_mode: "direct",
    proxy_url: "http://127.0.0.1:7890",
    source_overrides: {
      gee: "manual",
      bhoonidhi: "system",
      earthdata: "follow_global",
      cdse: "follow_global",
      usgs_m2m: "follow_global",
      dem: "follow_global",
      gacos: "follow_global",
      mpc: "follow_global",
      comet_licsar: "follow_global",
    },
  };
  let rejectSaves = false;
  let probeCalls = 0;

  const application = {
    getNetworkSettings: async () => ({ ...persisted }),
    saveNetworkSettings: async (settings: Record<string, unknown>) => {
      if (rejectSaves) {
        throw new Error("save_rpc_failed");
      }
      persisted = { ...settings };
      return settings;
    },
    probeProviderConnectivity: async () => {
      probeCalls += 1;
      return [
        { id: "cdse", site: "https://dataspace.copernicus.eu/", ok: true, latency_ms: 200, http_status: 200, error_code: "http_reached" },
      ];
    },
  };
  registerTestDesktopShellBridge({
    kind: "tauri",
    application,
  } as unknown as DesktopShellBridge);

  const view = render(<ProxiedNetworkProxySettingsTab />);
  const portInput = view.container.querySelector("#network-proxy-port") as HTMLInputElement;
  await waitFor(() => {
    assert.equal(portInput.value, "7890");
  });

  // 1. Invalid port 0: validation error must be preserved and probeProviderConnectivity must NEVER run
  fireEvent.change(portInput, { target: { value: "0" } });
  fireEvent.blur(portInput);
  await waitFor(() => {
    assert.match(view.container.textContent || "", /1 至 65535|between 1 and 65535/);
  });

  fireEvent.click(view.getByTestId("network-test-connection"));
  await Promise.resolve();
  assert.equal(probeCalls, 0);
  assert.match(view.container.textContent || "", /1 至 65535|between 1 and 65535/);

  // Fix port back to valid 7897 and let it persist cleanly
  fireEvent.change(portInput, { target: { value: "7897" } });
  fireEvent.blur(portInput);
  await waitFor(() => {
    assert.equal(persisted.proxy_url, "http://127.0.0.1:7897");
  });

  // 2. Rejected save RPC: clicking Test Connection keeps the save failure alert and never probes stale backend state
  rejectSaves = true;
  fireEvent.click(view.getByTestId("network-channel-select-cdse"));
  fireEvent.click(await view.findByRole("option", { name: "系统代理" }));
  await waitFor(() => {
    assert.match(view.container.textContent || "", /save_rpc_failed/);
  });

  fireEvent.click(view.getByTestId("network-test-connection"));
  await waitFor(() => {
    assert.match(view.container.textContent || "", /save_rpc_failed/);
  });
  assert.equal(probeCalls, 0);
  assert.equal((view.getByTestId("network-test-connection") as HTMLButtonElement).disabled, false);
});

test("three one-click scene presets switch all 10 channels cleanly while preserving upgraded 9-channel user overrides before preset click", async () => {
  let persisted: Record<string, unknown> = {
    ...directSettings,
    global_mode: "direct",
    source_overrides: {
      gee: "system",
      bhoonidhi: "direct",
      earthdata: "follow_global",
      cdse: "system",
      usgs_m2m: "follow_global",
      dem: "follow_global",
      gacos: "follow_global",
      mpc: "follow_global",
      comet_licsar: "follow_global",
    },
  };
  const savedPayloads: Record<string, unknown>[] = [];
  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      getNetworkSettings: async () => ({ ...persisted }),
      saveNetworkSettings: async (settings: Record<string, unknown>) => {
        savedPayloads.push(settings);
        persisted = { ...settings };
        return settings;
      },
    },
  } as unknown as DesktopShellBridge);

  const view = render(<ProxiedNetworkProxySettingsTab />);
  await waitFor(() => {
    assert.match(view.getByTestId("network-channel-effective-bhoonidhi").textContent || "", /直连/);
    assert.match(view.getByTestId("network-channel-effective-cdse").textContent || "", /系统代理/);
    assert.match(view.getByTestId("network-channel-effective-public_data").textContent || "", /系统代理/);
    assert.equal(view.getByTestId("network-preset-smart_split").getAttribute("aria-pressed"), "false");
  });

  fireEvent.click(view.getByTestId("network-preset-all_system"));
  await waitFor(() => {
    assert.equal(savedPayloads.length, 1);
    assert.equal(savedPayloads[0]!.global_mode, "system");
    assert.equal(savedPayloads[0]!.proxy_enabled, true);
    assert.equal(view.getByTestId("network-preset-all_system").getAttribute("aria-pressed"), "true");
    assert.match(view.getByTestId("network-channel-effective-earthdata").textContent || "", /系统代理/);
    assert.match(view.getByTestId("network-channel-effective-public_data").textContent || "", /系统代理/);
  });

  fireEvent.click(view.getByTestId("network-preset-all_direct"));
  await waitFor(() => {
    assert.equal(savedPayloads.length, 2);
    assert.equal(savedPayloads[1]!.global_mode, "direct");
    assert.equal(savedPayloads[1]!.proxy_enabled, false);
    assert.equal(view.getByTestId("network-preset-all_direct").getAttribute("aria-pressed"), "true");
    assert.match(view.getByTestId("network-channel-effective-gee").textContent || "", /直连/);
    assert.match(view.getByTestId("network-channel-effective-public_data").textContent || "", /直连/);
  });

  fireEvent.click(view.getByTestId("network-preset-smart_split"));
  await waitFor(() => {
    assert.equal(savedPayloads.length, 3);
    assert.equal(savedPayloads[2]!.global_mode, "direct");
    assert.equal(view.getByTestId("network-preset-smart_split").getAttribute("aria-pressed"), "true");
    assert.match(view.getByTestId("network-channel-effective-gee").textContent || "", /系统代理/);
    assert.match(view.getByTestId("network-channel-effective-bhoonidhi").textContent || "", /系统代理/);
    assert.match(view.getByTestId("network-channel-effective-public_data").textContent || "", /系统代理/);
    assert.match(view.getByTestId("network-channel-effective-cdse").textContent || "", /直连/);
  });
});

test("fresh clean profile shows COMET-LiCSAR as system proxy with smart_split preset active", async () => {
  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      getNetworkSettings: async () => ({
        ...directSettings,
        global_mode: "direct",
      }),
      saveNetworkSettings: async (settings: Record<string, unknown>) => settings,
    },
  } as unknown as DesktopShellBridge);

  const view = render(<ProxiedNetworkProxySettingsTab />);
  await waitFor(() => {
    assert.equal(view.getByTestId("network-preset-smart_split").getAttribute("aria-pressed"), "true");
    assert.match(view.getByTestId("network-channel-select-comet_licsar").textContent || "", /系统代理/);
    assert.match(view.getByTestId("network-channel-effective-comet_licsar").textContent || "", /当前生效：系统代理/);
  });
});
