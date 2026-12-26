import assert from "node:assert/strict";
import test from "node:test";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopShellBridge,
} from "../../lib/desktopShellBridge.ts";
import {
  BurstSafeRuntimeError,
  insarBurstSafeCancel,
  insarBurstSafeExport,
  insarBurstSafeProbe,
  insarBurstSafeValidate,
  type BurstSafeProbeRequest,
  type BurstSafeExportRequest,
  type SafePreflightRequest,
} from "./burstSafe.ts";

interface InvokeCall {
  command: string;
  args: Record<string, unknown> | undefined;
}

const invokeCalls: InvokeCall[] = [];
let invokeResult: unknown = {};
const originalWindowDescriptor = Object.getOwnPropertyDescriptor(globalThis, "window");

function installTauriInvokeMock(): void {
  registerTestDesktopShellBridge({ kind: "tauri" } as DesktopShellBridge);
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: {
      __TAURI_INTERNALS__: {
        invoke: async (command: string, args?: Record<string, unknown>) => {
          invokeCalls.push({ command, args });
          return invokeResult;
        },
      },
    },
  });
}

test.beforeEach(() => {
  invokeCalls.length = 0;
  invokeResult = {};
  installTauriInvokeMock();
});

test.afterEach(() => {
  clearTestDesktopShellBridge();
  if (originalWindowDescriptor) {
    Object.defineProperty(globalThis, "window", originalWindowDescriptor);
  } else {
    Reflect.deleteProperty(globalThis, "window");
  }
});

test("insarBurstSafeProbe serializes the request under the Tauri request argument", async () => {
  const request: BurstSafeProbeRequest = {
    burst_input_dir: "/data/s1/bursts",
    conda_env_path: "/opt/conda/envs/insar",
  };
  invokeResult = { burst2safe_available: true };

  const response = await insarBurstSafeProbe(request);

  assert.equal(response.burst2safe_available, true);
  assert.deepEqual(invokeCalls, [
    {
      command: "insar_burst_safe_probe",
      args: { request },
    },
  ]);
});

test("insarBurstSafeExport preserves run coordination and optional export fields", async () => {
  const request: BurstSafeExportRequest = {
    burst_input_dir: "/data/s1/bursts",
    output_dir: "/data/s1/safe",
    conda_env_path: null,
    all_anns: true,
    run_key: "burst-safe-test-1",
    timeout_secs: 900,
  };
  const preflight = { safe_dir: "/data/s1/safe/out.SAFE", overall_ok: true };
  invokeResult = {
    safe_dir: "/data/s1/safe/out.SAFE",
    safe_dirs: ["/data/s1/safe/out.SAFE", "/data/s1/safe/second.SAFE"],
    preflight,
    preflights: [preflight, { ...preflight, safe_dir: "/data/s1/safe/second.SAFE" }],
  };

  const response = await insarBurstSafeExport(request);

  assert.equal(response.safe_dir, "/data/s1/safe/out.SAFE");
  assert.deepEqual(response.safe_dirs, invokeResult.safe_dirs);
  assert.deepEqual(response.preflights, invokeResult.preflights);
  assert.deepEqual(invokeCalls, [
    {
      command: "insar_burst_safe_export",
      args: { request },
    },
  ]);
});

test("insarBurstSafeValidate serializes SAFE path and pre-flight mode", async () => {
  const request: SafePreflightRequest = {
    safe_dir: "/data/s1/safe/out.SAFE",
    mode: "inspect_and_patch",
  };
  invokeResult = { overall_ok: true };

  const response = await insarBurstSafeValidate(request);

  assert.equal(response.overall_ok, true);
  assert.deepEqual(invokeCalls, [
    {
      command: "insar_burst_safe_validate",
      args: { request },
    },
  ]);
});

test("insarBurstSafeCancel sends both camelCase and snake_case run keys", async () => {
  invokeResult = { cancelled: true };

  const response = await insarBurstSafeCancel("burst-safe-test-2");

  assert.equal(response.cancelled, true);
  assert.deepEqual(invokeCalls, [
    {
      command: "insar_burst_safe_cancel",
      args: {
        runKey: "burst-safe-test-2",
        run_key: "burst-safe-test-2",
      },
    },
  ]);
});

test("all Burst SAFE wrappers reject truthfully outside the Tauri runtime", async () => {
  clearTestDesktopShellBridge();

  const calls = [
    () => insarBurstSafeProbe({ burst_input_dir: "/data/bursts" }),
    () =>
      insarBurstSafeExport({
        burst_input_dir: "/data/bursts",
        output_dir: "/data/safe",
      }),
    () =>
      insarBurstSafeValidate({
        safe_dir: "/data/safe/out.SAFE",
        mode: "inspect_only",
      }),
    () => insarBurstSafeCancel("burst-safe-test-3"),
  ];

  for (const call of calls) {
    await assert.rejects(call, (error: unknown) => {
      assert.ok(error instanceof BurstSafeRuntimeError);
      assert.equal(error.code, "TAURI_RUNTIME_REQUIRED");
      assert.match(error.message, /requires the Tauri desktop runtime/);
      return true;
    });
  }
  assert.equal(invokeCalls.length, 0);
});
