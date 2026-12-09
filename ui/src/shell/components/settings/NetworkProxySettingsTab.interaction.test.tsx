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
