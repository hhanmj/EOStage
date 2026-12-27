import test from "node:test";
import assert from "node:assert/strict";
import {
  NISAR_GSLC_ERROR_CODES,
  NISAR_GSLC_PROGRESS_EVENT,
  extractNisarGslcErrorCode,
  isNisarGslcErrorCode,
  isTauriDesktopHost,
  listenNisarGslcProgress,
  preflightNisarGslcPair,
  runNisarGslcPair,
  runNisarGslcSbas,
  type NisarGslcPairResponse,
  type NisarGslcPreflightResponse,
  type NisarGslcProgressEvent,
  type NisarGslcSbasResponse,
  type NisarGslcTransport,
} from "./nisarGslcClient.ts";

test("NISAR GSLC error code guards recognize all 6 fail-closed codes", () => {
  assert.equal(NISAR_GSLC_ERROR_CODES.length, 6);
  for (const code of NISAR_GSLC_ERROR_CODES) {
    assert.equal(isNisarGslcErrorCode(code), true);
    assert.equal(extractNisarGslcErrorCode(code), code);
    assert.equal(extractNisarGslcErrorCode(new Error(`backend rejected: ${code}`)), code);
    assert.equal(extractNisarGslcErrorCode({ error_code: code }), code);
    assert.equal(extractNisarGslcErrorCode({ code }), code);
  }
  assert.equal(isNisarGslcErrorCode("UNKNOWN_ERROR"), false);
  assert.equal(extractNisarGslcErrorCode(new Error("generic failure")), null);
});

test("rejects IPC calls and event subscriptions outside Tauri desktop host", async () => {
  assert.equal(isTauriDesktopHost(), false);

  await assert.rejects(
    () =>
      preflightNisarGslcPair({
        master_h5: "/data/m.h5",
        secondary_h5: "/data/s.h5",
        frequency: "A",
        polarization: "HH",
      }),
    /TAURI_DESKTOP_HOST_UNAVAILABLE/,
  );

  await assert.rejects(
    () =>
      runNisarGslcPair({
        master_h5: "/data/m.h5",
        secondary_h5: "/data/s.h5",
        frequency: "A",
        polarization: "VV",
      }),
    /TAURI_DESKTOP_HOST_UNAVAILABLE/,
  );

  await assert.rejects(
    () =>
      runNisarGslcSbas({
        epoch_h5_paths: ["/data/e1.h5", "/data/e2.h5"],
        frequency: "A",
        polarization: "HH",
      }),
    /TAURI_DESKTOP_HOST_UNAVAILABLE/,
  );

  await assert.rejects(
    () => listenNisarGslcProgress(() => {}),
    /TAURI_DESKTOP_HOST_UNAVAILABLE/,
  );
});

test("forwards typed IPC payloads for preflight, single pair, and SBAS", async () => {
  const calls: Array<{ command: string; args: Record<string, unknown> | undefined }> = [];

  const mockPreflight: NisarGslcPreflightResponse = {
    ok: true,
    epsg: 32645,
    dx_m: 20,
    dy_m: -20,
    wavelength_m: 0.2384035,
    overlap_width: 512,
    overlap_height: 512,
    overlap_ratio: 0.94,
    temporal_baseline_days: 12,
    pass_direction: "Ascending",
    warnings: [],
  };

  const mockPair: NisarGslcPairResponse = {
    output_dir: "/proj/03_Ifg_Stacks/nisar_gslc_20260112_20260124_A_HH",
    mintpy_pair_dir: "/proj/03_Ifg_Stacks/nisar_gslc_20260112_20260124_A_HH/mintpy",
    qc_report: {
      epsg: 32645,
      wavelength_m: 0.2384035,
      dx_m: 40,
      dy_m: -40,
      overlap_width: 256,
      overlap_height: 256,
      overlap_ratio: 0.94,
      temporal_baseline_days: 12,
      mean_coherence: 0.78,
      valid_pixel_fraction: 0.96,
      unwrap_method: "mcf",
      warnings: [],
    },
    wgs84_bbox: [87.0, 28.0, 87.2, 28.2],
  };

  const mockSbas: NisarGslcSbasResponse = {
    output_dir: "/proj/03_Ifg_Stacks/nisar_gslc_sbas",
    pair_count: 3,
    completed_pairs: 2,
    resumed_pairs: 1,
    mintpy_ready_dir: "/proj/03_Ifg_Stacks/nisar_gslc_sbas",
    warnings: [],
  };

  const transport: NisarGslcTransport = {
    invoke: async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
      calls.push({ command, args });
      if (command === "preflight_nisar_gslc_pair") return mockPreflight as T;
      if (command === "run_nisar_gslc_pair") return mockPair as T;
      if (command === "run_nisar_gslc_sbas") return mockSbas as T;
      throw new Error(`unexpected command: ${command}`);
    },
  };

  const pre = await preflightNisarGslcPair(
    {
      master_h5: "/data/20260112.h5",
      secondary_h5: "/data/20260124.h5",
      frequency: "A",
      polarization: "HH",
      aoi_wgs84_bbox: [87.0, 28.0, 87.2, 28.2],
    },
    transport,
  );
  assert.equal(pre.epsg, 32645);
  assert.equal(calls[0]?.command, "preflight_nisar_gslc_pair");

  const pair = await runNisarGslcPair(
    {
      master_h5: "/data/20260112.h5",
      secondary_h5: "/data/20260124.h5",
      frequency: "A",
      polarization: "HH",
      multilook_x: 2,
      multilook_y: 2,
      unwrap_method: "mcf",
      export_mintpy_compat: true,
    },
    transport,
  );
  assert.equal(pair.qc_report.mean_coherence, 0.78);
  assert.equal(calls[1]?.command, "run_nisar_gslc_pair");

  const sbas = await runNisarGslcSbas(
    {
      epoch_h5_paths: ["/data/e1.h5", "/data/e2.h5", "/data/e3.h5"],
      frequency: "B",
      polarization: "VV",
      k_nearest: 2,
      resume_skip_valid: true,
    },
    transport,
  );
  assert.equal(sbas.pair_count, 3);
  assert.equal(calls[2]?.command, "run_nisar_gslc_sbas");
});

test("fail-closed client validation rejects cross-pol and invalid SBAS epochs", async () => {
  const noopTransport: NisarGslcTransport = {
    invoke: async () => {
      throw new Error("should not be called");
    },
  };

  await assert.rejects(
    () =>
      preflightNisarGslcPair(
        {
          master_h5: "/data/m.h5",
          secondary_h5: "/data/s.h5",
          frequency: "A",
          polarization: "HV" as unknown as "HH",
        },
        noopTransport,
      ),
    /NISAR_GSLC_POL_UNSUPPORTED/,
  );

  await assert.rejects(
    () =>
      runNisarGslcSbas(
        {
          epoch_h5_paths: ["/data/only_one.h5"],
          frequency: "A",
          polarization: "HH",
        },
        noopTransport,
      ),
    /at least 2/,
  );
});

test("subscribes to insar:nisar-gslc-progress and cleans up idempotently", async () => {
  let emittedHandler: ((payload: NisarGslcProgressEvent) => void) | null = null;
  let unlistenCalls = 0;
  let subscribedEvent = "";

  const transport: NisarGslcTransport = {
    invoke: async () => {
      throw new Error("unused");
    },
    listen: async <T>(event: string, handler: (payload: T) => void) => {
      subscribedEvent = event;
      emittedHandler = handler as (payload: NisarGslcProgressEvent) => void;
      return () => {
        unlistenCalls += 1;
      };
    },
  };

  const received: NisarGslcProgressEvent[] = [];
  const unlisten = await listenNisarGslcProgress((ev) => received.push(ev), transport);

  assert.equal(subscribedEvent, NISAR_GSLC_PROGRESS_EVENT);
  assert.ok(emittedHandler);

  emittedHandler!({ stage: "extract_h5", progress: 0.25 });
  emittedHandler!({ stage: "done", progress: 1.0 });
  assert.equal(received.length, 2);
  assert.equal(received[0]?.stage, "extract_h5");
  assert.equal(received[1]?.stage, "done");

  unlisten();
  unlisten();
  assert.equal(unlistenCalls, 1);

  emittedHandler!({ stage: "unwrap", progress: 0.5 });
  assert.equal(received.length, 2);
});
