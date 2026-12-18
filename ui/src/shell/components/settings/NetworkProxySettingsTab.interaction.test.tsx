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

test("per-channel routing renders all 8 channels with GEE and Bhoonidhi default proxy and supports selective manual override + reset", async () => {
  let persisted: Record<string, unknown> = {
    ...directSettings,
    global_mode: "direct",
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
  await waitFor(() => {
    assert.ok(view.getByTestId("network-channel-row-gee"));
    assert.ok(view.getByTestId("network-channel-default-badge-gee"));
    assert.ok(view.getByTestId("network-channel-default-badge-bhoonidhi"));
    assert.equal(view.queryByTestId("network-channel-default-badge-earthdata"), null);
    assert.match(view.getByTestId("network-channel-effective-gee").textContent || "", /系统代理/);
    assert.match(view.getByTestId("network-channel-effective-earthdata").textContent || "", /直连/);
  });

  // Configure manual port 7897 while global_mode stays direct, then set GEE to manual
  const portInput = view.container.querySelector("#network-proxy-port") as HTMLInputElement;
  fireEvent.change(portInput, { target: { value: "7897" } });
  fireEvent.blur(portInput);
  await waitFor(() => {
    assert.equal(savedPayloads.length, 1);
    assert.equal(savedPayloads[0]!.proxy_url, "http://127.0.0.1:7897");
    assert.equal(savedPayloads[0]!.global_mode, "direct");
  });

  // Open GEE channel SpSelect and select "手动代理"
  const geeTrigger = view.getByTestId("network-channel-select-gee");
  fireEvent.click(geeTrigger);
  const manualOpt = await view.findByRole("option", { name: "手动代理" });
  fireEvent.click(manualOpt);
  await waitFor(() => {
    assert.equal(savedPayloads.length, 2);
    const overrides = savedPayloads[1]!.source_overrides as Record<string, string>;
    assert.equal(overrides.gee, "manual");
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
