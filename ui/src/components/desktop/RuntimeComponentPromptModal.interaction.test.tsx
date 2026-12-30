import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider } from "../../i18n";
import { RuntimeComponentPromptModal } from "./RuntimeComponentPromptModal";
import type {
  ExtensionRegistryReport,
  RuntimeComponentInstallRequest,
  RuntimeComponentsReport,
} from "../../lib/bridge";

test.afterEach(() => cleanup());

const sampleRegistry: ExtensionRegistryReport = {
  ok: true,
  source_url: "https://api.gitcode.com/api/v5/repos/hhanmj/eostage-hub/raw/registry.json",
  updated_at: "2026-11-28T00:00:00Z",
  blocked_count: 0,
  entries: [
    {
      id: "native-gis-runtime",
      name: "Native GIS 高级地理信息引擎 (GDAL / PROJ)",
      kind: "component",
      version: "1.0.0",
      description: "GDAL/PROJ runtime",
      package: "https://example.invalid/native-gis-macos.zip",
      sha256: "a".repeat(64),
      size: 14_000_000,
      install_root: "runtime/gis",
      platform_packages: {
        "windows-x86_64": {
          package: "https://example.invalid/native-gis-win64.zip",
          sha256: "b".repeat(64),
          size: 25_572_230,
        },
      },
    },
    {
      id: "vertical-grid-egm2008",
      name: "EGM2008 Grid",
      kind: "component",
      version: "1.0.0",
      description: "EGM2008 grid",
      package: "https://example.invalid/egm2008.zip",
      sha256: "c".repeat(64),
      size: 80_603_138,
      install_root: "runtime/vertical-grids",
    },
  ],
};

const sampleRuntime: RuntimeComponentsReport = {
  ok: true,
  install_root: "D:\\EOStage",
  manifest_found: false,
  app_version: "2.2.0",
  host_platform: "windows-x86_64",
  components: [],
};

test("renders missing components and installs platform-matched packages then continues", async () => {
  const installedCalls: RuntimeComponentInstallRequest[] = [];
  let continuedCount = 0;
  let closedCount = 0;

  const view = render(
    <I18nProvider>
      <RuntimeComponentPromptModal
        open={true}
        missingComponents={["native-gis-runtime", "vertical-grid-egm2008"]}
        reason="dem_download_convert"
        fallbackActionLabel="仅下载原始 GeoTIFF（不转换）"
        onFallbackAction={() => {}}
        onOpenRuntimeSettings={() => {}}
        onInstalledContinue={() => {
          continuedCount += 1;
        }}
        onClose={() => {
          closedCount += 1;
        }}
        fetchRegistryOverride={async () => sampleRegistry}
        getRuntimeComponentsOverride={async () => sampleRuntime}
        installRuntimeComponentOverride={async (req) => {
          installedCalls.push(req);
          return {
            ok: true,
            component_id: req.component_id,
            version: "1.0.0",
            sha256: req.expected_sha256 || "",
            bytes_installed: 1000,
            install_path: `runtime/${req.component_id}`,
            status: "ready",
            detail: "ok",
          };
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    const nativeEl = view.queryByTestId("runtime-prompt-item-native-gis-runtime");
    assert.ok(nativeEl !== null);
    assert.ok(view.queryByTestId("runtime-prompt-item-vertical-grid-egm2008") !== null);
    const txt = nativeEl.textContent || "";
    assert.equal(txt.includes("(GDAL / PROJ)"), false);
    assert.ok(txt.includes("约 "));
    assert.equal(txt.includes("解压后占用更大"), false);
  });

  fireEvent.click(view.getByTestId("runtime-prompt-install-btn"));

  await waitFor(() => {
    assert.equal(installedCalls.length, 2);
  });
  assert.deepEqual(installedCalls, [
    {
      component_id: "native-gis-runtime",
      source: "https://example.invalid/native-gis-win64.zip",
      expected_sha256: "b".repeat(64),
    },
    {
      component_id: "vertical-grid-egm2008",
      source: "https://example.invalid/egm2008.zip",
      expected_sha256: "c".repeat(64),
    },
  ]);
  assert.equal(closedCount, 1);
  assert.equal(continuedCount, 1);
});

test("supports fallback raw download action, runtime settings navigation, and error retry", async () => {
  let fallbackCount = 0;
  let openSettingsCount = 0;
  let closedCount = 0;

  const view = render(
    <I18nProvider>
      <RuntimeComponentPromptModal
        open={true}
        missingComponents={["native-gis-runtime"]}
        reason="optical_aoi_clip"
        fallbackActionLabel="仅下载原始 GeoTIFF"
        onFallbackAction={() => {
          fallbackCount += 1;
        }}
        onOpenRuntimeSettings={() => {
          openSettingsCount += 1;
        }}
        onClose={() => {
          closedCount += 1;
        }}
        fetchRegistryOverride={async () => sampleRegistry}
        getRuntimeComponentsOverride={async () => sampleRuntime}
        installRuntimeComponentOverride={async () => {
          throw new Error("mirror timeout");
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("runtime-prompt-install-btn") !== null);
  });

  fireEvent.click(view.getByTestId("runtime-prompt-install-btn"));
  await waitFor(() => {
    const errEl = view.queryByTestId("runtime-prompt-error");
    assert.ok(errEl !== null && (errEl.textContent || "").includes("mirror timeout"));
  });

  fireEvent.click(view.getByTestId("runtime-prompt-fallback-btn"));
  assert.equal(fallbackCount, 1);
  assert.equal(closedCount, 1);

  fireEvent.click(view.getByTestId("runtime-prompt-open-settings-btn"));
  assert.equal(openSettingsCount, 1);
  assert.equal(closedCount, 2);
});

test("displays backend ShellError context when component install rejects", async () => {
  const view = render(
    <I18nProvider>
      <RuntimeComponentPromptModal
        open={true}
        missingComponents={["native-gis-runtime"]}
        reason="local_dem_convert"
        onOpenRuntimeSettings={() => {}}
        onClose={() => {}}
        fetchRegistryOverride={async () => sampleRegistry}
        getRuntimeComponentsOverride={async () => sampleRuntime}
        installRuntimeComponentOverride={async () => {
          throw {
            code: "V3_RUNTIME_COMPONENT_INSTALL_FAILED",
            message_key: "application_service.invalid_request",
            context: "SHA-256 校验失败：期望 abcd，实际 1234",
          };
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("runtime-prompt-install-btn") !== null);
  });

  fireEvent.click(view.getByTestId("runtime-prompt-install-btn"));
  await waitFor(() => {
    const errEl = view.queryByTestId("runtime-prompt-error");
    assert.ok(errEl !== null && (errEl.textContent || "").includes("SHA-256 校验失败"));
  });
});

test("RuntimeComponentPromptModal allows cancelling in-flight install via Cancel button, X button, or Escape without trapping user", async () => {
  let resolveInstall!: (res: any) => void;
  const cancelledIds: Array<string | undefined> = [];
  let continuedCount = 0;
  let closedCount = 0;

  const view = render(
    <I18nProvider>
      <RuntimeComponentPromptModal
        open={true}
        missingComponents={["native-gis-runtime"]}
        reason="dem_download_convert"
        onOpenRuntimeSettings={() => {}}
        onInstalledContinue={() => {
          continuedCount += 1;
        }}
        onClose={() => {
          closedCount += 1;
        }}
        fetchRegistryOverride={async () => sampleRegistry}
        getRuntimeComponentsOverride={async () => sampleRuntime}
        installRuntimeComponentOverride={async () =>
          new Promise((resolve) => {
            resolveInstall = resolve;
          })
        }
        cancelRuntimeComponentInstallOverride={async (id) => {
          cancelledIds.push(id);
          return { ok: true, cancelled: true };
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("runtime-prompt-install-btn") !== null);
  });

  fireEvent.click(view.getByTestId("runtime-prompt-install-btn"));

  await waitFor(() => {
    assert.ok(view.queryByTestId("runtime-prompt-cancel-install-btn") !== null);
  });
  // X close button must NEVER be disabled while installing
  const closeBtn = view.getByTestId("runtime-prompt-close-btn") as HTMLButtonElement;
  assert.equal(closeBtn.disabled, false);

  // Clicking Cancel Install aborts cleanly, invokes cancel hook with componentId, and shows cancelled notice
  fireEvent.click(view.getByTestId("runtime-prompt-cancel-install-btn"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("runtime-prompt-cancelled-notice") !== null);
    assert.ok(view.queryByTestId("runtime-prompt-install-btn") !== null);
  });
  assert.deepEqual(cancelledIds, ["native-gis-runtime"]);

  // Late resolution of the cancelled install promise must NOT fire onInstalledContinue or close modal
  resolveInstall({
    ok: true,
    component_id: "native-gis-runtime",
    version: "1.0.0",
    sha256: "b".repeat(64),
    bytes_installed: 1000,
    install_path: "runtime/gis",
    status: "ready",
    detail: "ok",
  });
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(continuedCount, 0);
  assert.equal(closedCount, 0);

  // Start install again and verify X button closes and cancels immediately
  fireEvent.click(view.getByTestId("runtime-prompt-install-btn"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("runtime-prompt-cancel-install-btn") !== null);
  });
  fireEvent.click(closeBtn);
  assert.equal(closedCount, 1);
  assert.deepEqual(cancelledIds, ["native-gis-runtime", "native-gis-runtime"]);
});

test("RuntimeComponentPromptModal disables install and shows platform notice on Linux when native-gis-runtime lacks linux-x86_64 package", async () => {
  let installCalls = 0;
  const linuxOnlyUnsupportedRegistry = {
    ...sampleRegistry,
    entries: [
      {
        id: "native-gis-runtime",
        name: "Native GIS",
        kind: "component" as const,
        version: "1.0.0",
        description: "GDAL/PROJ",
        package: "https://example.invalid/macos.zip",
        sha256: "a".repeat(64),
        size: 14_025_059,
        install_root: "runtime/gis",
        platforms: ["macos-aarch64", "windows-x86_64"],
        platform_packages: {
          "macos-aarch64": {
            package: "https://example.invalid/macos.zip",
            sha256: "a".repeat(64),
            size: 14_025_059,
          },
        },
      },
    ],
  };

  const view = render(
    <I18nProvider>
      <RuntimeComponentPromptModal
        open={true}
        missingComponents={["native-gis-runtime"]}
        reason="local_dem_convert"
        onOpenRuntimeSettings={() => {}}
        onClose={() => {}}
        fetchRegistryOverride={async () => linuxOnlyUnsupportedRegistry}
        getRuntimeComponentsOverride={async () => ({
          ...sampleRuntime,
          host_platform: "linux-x86_64",
        })}
        installRuntimeComponentOverride={async () => {
          installCalls += 1;
          throw new Error("must not download macOS package on Linux");
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    const notice = view.queryByTestId("runtime-prompt-platform-unavailable");
    assert.ok(notice !== null && (notice.textContent || "").includes("linux-x86_64"));
  });

  const installBtn = view.getByTestId("runtime-prompt-install-btn") as HTMLButtonElement;
  assert.equal(installBtn.disabled, true);
  fireEvent.click(installBtn);
  assert.equal(installCalls, 0);
});
