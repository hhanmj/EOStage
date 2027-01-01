import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import React from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import {
  DEFAULT_WSL2_DISTRO_NAME,
  DEFAULT_WSL2_PROFILE_ID,
  setWsl2PlatformOverrideForTests,
  setWsl2RuntimeTestAdapterForTests,
  type Wsl2BootstrapPreflightReport,
  type Wsl2InstallReceipt,
  type Wsl2UninstallReceipt,
} from "../../shell/api/wsl2Runtime";
import {
  setRemoteComputeTestAdapterForTests,
  type RemoteSshProfileRecord,
} from "../../shell/api/remoteCompute";
import {
  resetWsl2InstallStateForTests,
  Wsl2SetupWizard,
} from "./Wsl2SetupWizard";

function makePreflight(
  overrides: Partial<Wsl2BootstrapPreflightReport> = {},
): Wsl2BootstrapPreflightReport {
  return {
    available: true,
    host_supported: true,
    target_distro: DEFAULT_WSL2_DISTRO_NAME,
    distro_state: "stopped",
    distro_version: 2,
    sandbox_enforcement: "bwrap_ro_zone_r",
    bwrap_ro_verified: true,
    wsl_conf_hardened: true,
    ext4_free_gb: 95.2,
    gpu_available: true,
    gpu_model: "NVIDIA RTX 4090",
    detected_packages: { isce3: "0.24.0", dolphin: "0.31.1" },
    host_report: {
      available: true,
      host_supported: true,
      target_distro: DEFAULT_WSL2_DISTRO_NAME,
      distro_state: "stopped",
      distro_version: 2,
      host_status: {
        default_distribution: DEFAULT_WSL2_DISTRO_NAME,
        default_version: 2,
        wsl_version: "2.3.26.0",
        kernel_version: "5.15.167.4-microsoft-standard-WSL2",
        kernel_semver: [5, 15, 167],
        virtualization_disabled: false,
      },
      installed_distros: [
        {
          name: DEFAULT_WSL2_DISTRO_NAME,
          state: "stopped",
          version: 2,
          is_default: true,
        },
      ],
      supports_gpu: true,
      supports_dockerless_linux: true,
      blockers: [],
      warnings: [],
    },
    blockers: [],
    warnings: [],
    ...overrides,
  };
}

describe("Wsl2SetupWizard interaction tests", () => {
  afterEach(() => {
    cleanup();
    resetWsl2InstallStateForTests();
    setWsl2RuntimeTestAdapterForTests(null);
    setWsl2PlatformOverrideForTests(null);
    setRemoteComputeTestAdapterForTests(null);
  });

  it("shows graceful informational badge and hides Windows-only controls on non-Windows hosts", () => {
    setWsl2PlatformOverrideForTests(false);
    const { getByTestId, queryByTestId } = render(
      <I18nProvider>
        <Wsl2SetupWizard />
      </I18nProvider>,
    );

    assert.ok(getByTestId("wsl2-non-windows-notice"));
    assert.ok(getByTestId("wsl2-zone-r-notice"));
    assert.equal(queryByTestId("wsl2-install-btn"), null);
    assert.equal(queryByTestId("wsl2-uninstall-btn"), null);
    assert.equal(queryByTestId("wsl2-preflight-checklist"), null);
  });

  it("renders all 5 passing steps, ready badge, and auto-syncs local_wsl2 profile on ready Windows host", async () => {
    setWsl2PlatformOverrideForTests(true);
    const upsertedProfiles: RemoteSshProfileRecord[] = [];
    setRemoteComputeTestAdapterForTests({
      listProfiles: async () => [],
      upsertProfile: async (profile) => {
        upsertedProfiles.push(profile);
        return profile;
      },
    });
    setWsl2RuntimeTestAdapterForTests({
      preflight: async () => makePreflight(),
    });

    const syncedIds: string[] = [];
    const { getByTestId } = render(
      <I18nProvider>
        <Wsl2SetupWizard onProfileSynced={(p) => syncedIds.push(p.profile_id)} />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(getByTestId("wsl2-ready-badge"));
      assert.equal(upsertedProfiles.length, 1);
    });

    assert.equal(getByTestId("wsl2-step-host").getAttribute("data-state"), "pass");
    assert.equal(getByTestId("wsl2-step-kernel").getAttribute("data-state"), "pass");
    assert.equal(getByTestId("wsl2-step-distro").getAttribute("data-state"), "pass");
    assert.equal(getByTestId("wsl2-step-sandbox").getAttribute("data-state"), "pass");
    assert.equal(getByTestId("wsl2-step-sha256").getAttribute("data-state"), "pass");
    assert.ok(getByTestId("wsl2-uninstall-btn"));

    assert.equal(upsertedProfiles[0].profile_id, DEFAULT_WSL2_PROFILE_ID);
    assert.equal(upsertedProfiles[0].target_kind, "local_wsl2");
    assert.equal(upsertedProfiles[0].wsl2_target?.distro_name, DEFAULT_WSL2_DISTRO_NAME);
    assert.equal(upsertedProfiles[0].wsl2_target?.network_policy, "deny");
    assert.deepEqual(syncedIds, [DEFAULT_WSL2_PROFILE_ID]);
  });

  it("blocks installation and highlights failures when WSL2 is missing or kernel is too old", async () => {
    setWsl2PlatformOverrideForTests(true);
    setWsl2RuntimeTestAdapterForTests({
      preflight: async () =>
        makePreflight({
          available: false,
          distro_state: "not_installed",
          bwrap_ro_verified: false,
          wsl_conf_hardened: false,
          host_report: {
            available: false,
            host_supported: true,
            target_distro: DEFAULT_WSL2_DISTRO_NAME,
            distro_state: "not_installed",
            host_status: {
              wsl_version: "2.0.9.0",
              kernel_version: "5.10.16.3-microsoft-standard-WSL2",
              kernel_semver: [5, 10, 16],
              virtualization_disabled: false,
            },
            installed_distros: [],
            supports_gpu: false,
            supports_dockerless_linux: false,
            blockers: ["WSL2_KERNEL_TOO_OLD"],
            warnings: [],
          },
          blockers: ["WSL2_KERNEL_TOO_OLD"],
        }),
    });

    const { getByTestId } = render(
      <I18nProvider>
        <Wsl2SetupWizard />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(getByTestId("wsl2-blockers-box"));
    });

    assert.equal(getByTestId("wsl2-step-kernel").getAttribute("data-state"), "fail");
    assert.equal(
      (getByTestId("wsl2-install-btn") as HTMLButtonElement).disabled,
      true,
    );
  });

  it("P1-1: keeps buttons locked without calling cancelWsl2Run during in-flight install, and re-attaches cleanly across unmount/remount", async () => {
    setWsl2PlatformOverrideForTests(true);
    const cancelledRunIds: string[] = [];
    let installCallCount = 0;
    let installed = false;
    let resolveInstall!: (receipt: Wsl2InstallReceipt) => void;

    setRemoteComputeTestAdapterForTests({
      listProfiles: async () => [],
      upsertProfile: async (profile) => profile,
    });
    setWsl2RuntimeTestAdapterForTests({
      preflight: async () =>
        installed
          ? makePreflight()
          : makePreflight({
              available: false,
              distro_state: "not_installed",
              bwrap_ro_verified: false,
              wsl_conf_hardened: false,
              blockers: [],
              host_report: {
                ...makePreflight().host_report,
                available: false,
                distro_state: "not_installed",
                installed_distros: [],
                blockers: [],
              },
            }),
      install: async () => {
        installCallCount += 1;
        return new Promise<Wsl2InstallReceipt>((resolve) => {
          resolveInstall = resolve;
        });
      },
      cancelRun: async (req) => {
        cancelledRunIds.push(req.run_id);
        return {
          run_id: req.run_id,
          distro_name: DEFAULT_WSL2_DISTRO_NAME,
          sigterm_sent: true,
          sigkill_sent: false,
          distro_terminated: false,
          already_exited: false,
          elapsed_ms: 45,
        };
      },
    });

    const firstRender = render(
      <I18nProvider>
        <Wsl2SetupWizard />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.equal(
        (firstRender.getByTestId("wsl2-install-btn") as HTMLButtonElement).disabled,
        false,
      );
    });

    fireEvent.click(firstRender.getByTestId("wsl2-install-btn"));
    await waitFor(() => {
      assert.ok(firstRender.getByTestId("wsl2-install-progress"));
      assert.ok(firstRender.getByTestId("wsl2-install-waiting-notice"));
    });

    // Mutating buttons must stay locked/hidden and NO mismatched cancel button or cancelWsl2Run call
    assert.equal(firstRender.queryByTestId("wsl2-install-cancel-btn"), null);
    assert.equal(firstRender.queryByTestId("wsl2-install-btn"), null);
    assert.equal(firstRender.queryByTestId("wsl2-uninstall-btn"), null);
    assert.equal(cancelledRunIds.length, 0);

    // Unmount and remount while install is still in-flight -> must re-attach, NOT unlock buttons
    firstRender.unmount();

    const secondRender = render(
      <I18nProvider>
        <Wsl2SetupWizard />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(secondRender.getByTestId("wsl2-install-progress"));
      assert.ok(secondRender.getByTestId("wsl2-install-waiting-notice"));
    });
    assert.equal(secondRender.queryByTestId("wsl2-install-btn"), null);
    assert.equal(secondRender.queryByTestId("wsl2-uninstall-btn"), null);
    assert.equal(installCallCount, 1);

    // Settle the in-flight install promise cleanly inside act()
    installed = true;
    await act(async () => {
      resolveInstall({
        distro_name: DEFAULT_WSL2_DISTRO_NAME,
        install_dir: "C:\\EOStage\\wsl2-isce3",
        rootfs_version: "2026.04",
        verified_sha256: "a".repeat(64),
        archive_bytes: 1000,
        offline_import: false,
        reinstalled: false,
        wsl_conf_hardened: true,
        detected_packages: {},
      });
    });

    await waitFor(() => {
      assert.equal(secondRender.queryByTestId("wsl2-install-progress"), null);
      assert.ok(secondRender.getByTestId("wsl2-ready-badge"));
    });
    assert.equal(cancelledRunIds.length, 0);
  });

  it("completes two-step Uninstall confirmation and refreshes preflight", async () => {
    setWsl2PlatformOverrideForTests(true);
    let installed = true;
    const uninstallCalls: string[] = [];

    setRemoteComputeTestAdapterForTests({
      listProfiles: async () => [],
      upsertProfile: async (profile) => profile,
    });
    setWsl2RuntimeTestAdapterForTests({
      preflight: async () =>
        installed
          ? makePreflight()
          : makePreflight({
              available: false,
              distro_state: "not_installed",
              bwrap_ro_verified: false,
              wsl_conf_hardened: false,
              blockers: ["WSL2_DISTRO_NOT_INSTALLED"],
            }),
      uninstall: async (req) => {
        installed = false;
        uninstallCalls.push(req?.distro_name ?? "");
        const receipt: Wsl2UninstallReceipt = {
          distro_name: DEFAULT_WSL2_DISTRO_NAME,
          terminated: true,
          unregistered: true,
          install_dir_removed: true,
        };
        return receipt;
      },
    });

    const { getByTestId, queryByTestId } = render(
      <I18nProvider>
        <Wsl2SetupWizard />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(getByTestId("wsl2-uninstall-btn"));
    });

    fireEvent.click(getByTestId("wsl2-uninstall-btn"));
    assert.ok(getByTestId("wsl2-uninstall-confirm-panel"));

    fireEvent.click(getByTestId("wsl2-uninstall-confirm-btn"));
    await waitFor(() => {
      assert.equal(queryByTestId("wsl2-uninstall-confirm-panel"), null);
      assert.equal(getByTestId("wsl2-step-distro").getAttribute("data-state"), "warn");
    });
    assert.deepEqual(uninstallCalls, [DEFAULT_WSL2_DISTRO_NAME]);
  });

  it("preserves custom display_name, install_dir, and Zone-R/Zone-W settings when preflight runs on an existing local_wsl2 profile", async () => {
    setWsl2PlatformOverrideForTests(true);
    const existingCustomProfile: RemoteSshProfileRecord = {
      profile_id: DEFAULT_WSL2_PROFILE_ID,
      display_name: "My Custom WSL2 Workstation",
      target_kind: "local_wsl2",
      wsl2_target: {
        id: `local_wsl2:${DEFAULT_WSL2_DISTRO_NAME}`,
        distro_name: DEFAULT_WSL2_DISTRO_NAME,
        install_dir_win: "D:\\Custom\\EOStage-WSL2",
        work_root_posix: "/var/custom-eostage",
        conda_env_dir: "/opt/custom-conda",
        gpu_enabled: true,
        network_policy: "deny",
      },
      host: "",
      port: 22,
      user: "",
      auth: { mode: "ssh_agent" },
      host_key_policy: "strict_yes",
      known_hosts_file: null,
      proxy_jump: null,
      default_zone_r_root: "/mnt/d/sar-archive",
      default_zone_w_root: "/var/custom-eostage",
      default_partition: "wsl2-local",
      default_account: null,
      connect_timeout_secs: 30,
    };
    const upserted: RemoteSshProfileRecord[] = [];
    const synced: RemoteSshProfileRecord[] = [];

    setRemoteComputeTestAdapterForTests({
      listProfiles: async () => [existingCustomProfile],
      upsertProfile: async (profile) => {
        upserted.push(profile);
        return profile;
      },
    });
    setWsl2RuntimeTestAdapterForTests({
      preflight: async () => makePreflight({ gpu_available: true }),
    });

    const { getByTestId } = render(
      <I18nProvider>
        <Wsl2SetupWizard
          onProfileSynced={(saved) => {
            synced.push(saved);
          }}
        />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(getByTestId("wsl2-ready-badge"));
      assert.equal(synced.length, 1);
    });

    // Identical existing profile must not be overwritten with defaults
    assert.equal(upserted.length, 0);
    assert.equal(synced[0].display_name, "My Custom WSL2 Workstation");
    assert.equal(synced[0].wsl2_target?.install_dir_win, "D:\\Custom\\EOStage-WSL2");
    assert.equal(synced[0].default_zone_r_root, "/mnt/d/sar-archive");
    assert.equal(synced[0].default_zone_w_root, "/var/custom-eostage");
    assert.equal(synced[0].wsl2_target?.conda_env_dir, "/opt/custom-conda");
  });

  it("localizes not_installed, unavailable, and WSL2_DISTRO_NOT_INSTALLED with accessible browse button names across zh-CN, en, and ja", async () => {
    setWsl2PlatformOverrideForTests(true);
    setWsl2RuntimeTestAdapterForTests({
      preflight: async () =>
        makePreflight({
          available: false,
          distro_state: "not_installed",
          sandbox_enforcement: "unavailable",
          bwrap_ro_verified: false,
          wsl_conf_hardened: false,
          blockers: ["WSL2_DISTRO_NOT_INSTALLED"],
          host_report: {
            ...makePreflight().host_report,
            available: false,
            distro_state: "not_installed",
            installed_distros: [],
            blockers: ["WSL2_DISTRO_NOT_INSTALLED"],
          },
        }),
    });

    const cases = [
      {
        locale: "zh-CN" as const,
        distroText: "未安装",
        sandboxText: "暂不可用",
        blockerText: "尚未安装专用发行版「EOStage-ISCE3」，请点击下方一键安装或导入离线镜像包。",
        browseAria: "浏览 WSL2 安装目录",
        detailsSummary: "诊断详情",
      },
      {
        locale: "en" as const,
        distroText: "Not installed",
        sandboxText: "Unavailable",
        blockerText:
          'The dedicated distribution "EOStage-ISCE3" is not installed yet. Click 1-Click Install below or import an offline rootfs archive.',
        browseAria: "Browse WSL2 install directory",
        detailsSummary: "Diagnostic details",
      },
      {
        locale: "ja" as const,
        distroText: "未インストール",
        sandboxText: "利用不可",
        blockerText:
          "専用ディストリビューション「EOStage-ISCE3」はまだインストールされていません。下のワンクリックインストールをクリックするか、オフラインアーカイブを読み込んでください。",
        browseAria: "WSL2 インストール先を参照",
        detailsSummary: "診断詳細",
      },
    ];

    try {
      for (const c of cases) {
        window.localStorage.setItem(LOCALE_STORAGE_KEY, c.locale);
        setCurrentLocale(c.locale);
        const view = render(
          <I18nProvider>
            <Wsl2SetupWizard />
          </I18nProvider>,
        );

        await waitFor(() => {
          assert.ok(view.getByTestId("wsl2-blockers-box"));
        });

        const distroEl = view.getByTestId("wsl2-step-distro");
        assert.ok(distroEl.textContent?.includes(c.distroText), `${c.locale}: missing ${c.distroText}`);
        assert.equal(distroEl.textContent?.includes("not_installed"), false, `${c.locale}: leaked raw not_installed`);

        const sandboxEl = view.getByTestId("wsl2-step-sandbox");
        assert.ok(sandboxEl.textContent?.includes(c.sandboxText), `${c.locale}: missing ${c.sandboxText}`);
        assert.equal(sandboxEl.textContent?.includes("unavailable"), false, `${c.locale}: leaked raw unavailable`);

        const blockersEl = view.getByTestId("wsl2-blockers-box");
        assert.ok(blockersEl.textContent?.includes(c.blockerText), `${c.locale}: missing localized blocker text`);
        const liEl = blockersEl.querySelector("li[data-blocker-code='WSL2_DISTRO_NOT_INSTALLED']");
        assert.ok(liEl !== null);
        assert.equal(liEl.textContent?.includes("WSL2_DISTRO_NOT_INSTALLED"), false);
        assert.equal(liEl.getAttribute("title"), "WSL2_DISTRO_NOT_INSTALLED");

        const detailsEl = blockersEl.querySelector("details");
        assert.ok(detailsEl !== null);
        assert.equal(detailsEl.open, false);
        assert.ok(detailsEl.querySelector("summary")?.textContent?.includes(c.detailsSummary));
        assert.ok(detailsEl.textContent?.includes("WSL2_DISTRO_NOT_INSTALLED"));

        const browseBtn = view.getByTestId("wsl2-browse-dir-btn");
        assert.equal(browseBtn.getAttribute("aria-label"), c.browseAria);
        assert.equal(browseBtn.getAttribute("title"), c.browseAria);

        view.unmount();
      }
    } finally {
      window.localStorage.removeItem(LOCALE_STORAGE_KEY);
      setCurrentLocale("zh-CN");
    }
  });
});
