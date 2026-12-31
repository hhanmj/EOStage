import test from "node:test";
import assert from "node:assert/strict";
import {
  cancelWsl2Run,
  DEFAULT_WSL2_DISTRO_NAME,
  detectIsWindowsPlatform,
  extractWsl2BlockerCode,
  extractWsl2Error,
  hasWsl2KernelAtLeast,
  installWsl2Rootfs,
  KNOWN_WSL2_ERROR_CODES,
  preflightWsl2Runtime,
  setWsl2PlatformOverrideForTests,
  setWsl2RuntimeTestAdapterForTests,
  uninstallWsl2Rootfs,
  type Wsl2BootstrapPreflightReport,
  type Wsl2CancelReceipt,
  type Wsl2InstallReceipt,
  type Wsl2UninstallReceipt,
} from "./wsl2Runtime.ts";

function makeSamplePreflight(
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
    ext4_free_gb: 82.4,
    gpu_available: true,
    gpu_model: "NVIDIA RTX 4080",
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

test("KNOWN_WSL2_ERROR_CODES contains all 27 backend error codes", () => {
  assert.equal(KNOWN_WSL2_ERROR_CODES.size, 27);
  for (const code of [
    "WSL2_KERNEL_TOO_OLD",
    "WSL2_ROOTFS_SHA256_MISMATCH",
    "WSL2_REQUIRES_WINDOWS_HOST",
    "WSL2_DOWNLOAD_FAILED",
    "WSL2_POST_IMPORT_VERIFY_FAILED",
    "WSL2_PACKAGE_MISSING",
    "WSL2_INVALID_CONTRACT",
    "WSL2_INVALID_REQUEST",
    "WSL2_SECURITY_REJECTED",
    "WSL2_ARCHIVE_TOO_LARGE",
    "WSL2_COMMAND_FAILED",
    "WSL2_IO_ERROR",
    "WSL2_TASK_JOIN",
    "WSL2_CANCELLED",
    "WSL2_INSUFFICIENT_DISK_SPACE",
  ]) {
    assert.equal(KNOWN_WSL2_ERROR_CODES.has(code), true, `missing ${code}`);
  }
});

test("hasWsl2KernelAtLeast enforces 5.15.0 minimum kernel semver", () => {
  assert.equal(hasWsl2KernelAtLeast([5, 15, 0]), true);
  assert.equal(hasWsl2KernelAtLeast([5, 15, 167]), true);
  assert.equal(hasWsl2KernelAtLeast([6, 1, 0]), true);
  assert.equal(hasWsl2KernelAtLeast([5, 14, 99]), false);
  assert.equal(hasWsl2KernelAtLeast([4, 19, 128]), false);
  assert.equal(hasWsl2KernelAtLeast(null), null);
});

test("extractWsl2Error parses structured, JSON-string, and plain errors", () => {
  const fromObj = extractWsl2Error({
    code: "WSL2_KERNEL_TOO_OLD",
    message: "Kernel 5.10.16 is below 5.15.0",
  });
  assert.equal(fromObj.code, "WSL2_KERNEL_TOO_OLD");
  assert.match(fromObj.message, /WSL2_KERNEL_TOO_OLD/);

  const fromJson = extractWsl2Error(
    new Error(
      JSON.stringify({
        code: "WSL2_ROOTFS_SHA256_MISMATCH",
        context: "SHA-256 mismatch on archive",
      }),
    ),
  );
  assert.equal(fromJson.code, "WSL2_ROOTFS_SHA256_MISMATCH");
  assert.match(fromJson.message, /SHA-256 mismatch/);

  assert.equal(
    extractWsl2BlockerCode("Preflight failed: WSL2_NOT_ENABLED on host"),
    "WSL2_NOT_ENABLED",
  );
});

test("detectIsWindowsPlatform honors test override cleanly", () => {
  try {
    setWsl2PlatformOverrideForTests(true);
    assert.equal(detectIsWindowsPlatform(), true);
    setWsl2PlatformOverrideForTests(false);
    assert.equal(detectIsWindowsPlatform(), false);
  } finally {
    setWsl2PlatformOverrideForTests(null);
  }
});

test("WSL2 IPC wrappers delegate to test adapter and enforce non-empty required inputs", async () => {
  const calls: string[] = [];
  const installReceipt: Wsl2InstallReceipt = {
    distro_name: DEFAULT_WSL2_DISTRO_NAME,
    install_dir: "C:\\EOStage\\wsl2-isce3",
    rootfs_version: "2026.04",
    verified_sha256: "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
    archive_bytes: 512_000_000,
    offline_import: false,
    reinstalled: false,
    wsl_conf_hardened: true,
    detected_packages: { isce3: "0.24.0" },
  };
  const uninstallReceipt: Wsl2UninstallReceipt = {
    distro_name: DEFAULT_WSL2_DISTRO_NAME,
    terminated: true,
    unregistered: true,
    install_dir_removed: true,
  };
  const cancelReceipt: Wsl2CancelReceipt = {
    run_id: "run-123",
    distro_name: DEFAULT_WSL2_DISTRO_NAME,
    pgid: 4242,
    sigterm_sent: true,
    sigkill_sent: false,
    distro_terminated: false,
    already_exited: false,
    elapsed_ms: 120,
  };

  setWsl2RuntimeTestAdapterForTests({
    preflight: async (req) => {
      calls.push(`preflight:${req?.distro_name ?? ""}`);
      return makeSamplePreflight();
    },
    install: async (req) => {
      calls.push(`install:${req.install_dir}`);
      return installReceipt;
    },
    uninstall: async (req) => {
      calls.push(`uninstall:${req?.distro_name ?? ""}`);
      return uninstallReceipt;
    },
    cancelRun: async (req) => {
      calls.push(`cancel:${req.run_id}`);
      return cancelReceipt;
    },
  });

  try {
    const pf = await preflightWsl2Runtime({ distro_name: DEFAULT_WSL2_DISTRO_NAME });
    assert.equal(pf.available, true);

    await assert.rejects(
      () => installWsl2Rootfs({ install_dir: "   " }),
      /WSL2_INVALID_INSTALL_DIR/,
    );
    const ins = await installWsl2Rootfs({ install_dir: "  C:\\EOStage\\wsl2-isce3  " });
    assert.equal(ins.verified_sha256, installReceipt.verified_sha256);

    await assert.rejects(() => cancelWsl2Run({ run_id: "" }), /WSL2_INVALID_RUN_ID/);
    const can = await cancelWsl2Run({ run_id: "run-123" });
    assert.equal(can.sigterm_sent, true);

    const un = await uninstallWsl2Rootfs({ distro_name: DEFAULT_WSL2_DISTRO_NAME });
    assert.equal(un.unregistered, true);

    assert.deepEqual(calls, [
      `preflight:${DEFAULT_WSL2_DISTRO_NAME}`,
      "install:C:\\EOStage\\wsl2-isce3",
      "cancel:run-123",
      `uninstall:${DEFAULT_WSL2_DISTRO_NAME}`,
    ]);
  } finally {
    setWsl2RuntimeTestAdapterForTests(null);
  }
});
