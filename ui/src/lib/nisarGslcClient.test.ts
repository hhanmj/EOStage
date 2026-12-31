import test from "node:test";
import assert from "node:assert/strict";
import {
  NISAR_GSLC_ALL_ERROR_CODES,
  NISAR_GSLC_ERROR_CODES,
  NISAR_GSLC_EXTRACTOR_ERROR_CODES,
  NISAR_GSLC_IPC_ERROR_CODES,
  NISAR_GSLC_PROGRESS_EVENT,
  NISAR_GSLC_STREAMING_DEFAULTS,
  assertValidStreamingOptions,
  cancelNisarGslcJob,
  computeTiledUnwrapWorkerCount,
  extractNisarGslcErrorCode,
  isNisarGslcAllErrorCode,
  isNisarGslcErrorCode,
  isTauriDesktopHost,
  listenNisarGslcProgress,
  planNisarSbasNetwork,
  preflightNisarGslcPair,
  runNisarGslcPair,
  runNisarGslcSbas,
  type NisarGslcCancelResponse,
  type NisarGslcPairResponse,
  type NisarGslcPreflightResponse,
  type NisarGslcProgressEvent,
  type NisarGslcSbasResponse,
  type NisarGslcTransport,
} from "./nisarGslcClient.ts";

test("NISAR GSLC error code guards recognize all grid, extractor, and IPC codes", () => {
  assert.equal(NISAR_GSLC_ERROR_CODES.length, 6);
  assert.equal(NISAR_GSLC_EXTRACTOR_ERROR_CODES.length, 3);
  assert.equal(NISAR_GSLC_IPC_ERROR_CODES.length, 10);
  assert.equal(NISAR_GSLC_ALL_ERROR_CODES.length, 19);

  for (const code of NISAR_GSLC_ERROR_CODES) {
    assert.equal(isNisarGslcErrorCode(code), true);
    assert.equal(isNisarGslcAllErrorCode(code), true);
    assert.equal(extractNisarGslcErrorCode(code), code);
    assert.equal(extractNisarGslcErrorCode(new Error(`backend rejected: ${code}`)), code);
    assert.equal(extractNisarGslcErrorCode({ error_code: code }), code);
    assert.equal(extractNisarGslcErrorCode({ code }), code);
    assert.equal(
      extractNisarGslcErrorCode({ code: "GENERIC", message_key: "k", context: `detail: ${code}` }),
      code,
    );
  }
  for (const code of NISAR_GSLC_EXTRACTOR_ERROR_CODES) {
    assert.equal(isNisarGslcErrorCode(code), false);
    assert.equal(isNisarGslcAllErrorCode(code), true);
    assert.equal(extractNisarGslcErrorCode(new Error(`${code}: detail`)), code);
    assert.equal(extractNisarGslcErrorCode({ error_code: code }), code);
  }
  for (const code of NISAR_GSLC_IPC_ERROR_CODES) {
    assert.equal(isNisarGslcErrorCode(code), false);
    assert.equal(isNisarGslcAllErrorCode(code), true);
    assert.equal(extractNisarGslcErrorCode({ code, message_key: "k", context: "msg" }), code);
    assert.equal(extractNisarGslcErrorCode({ context: `wrapped ${code}` }), code);
  }
  assert.equal(isNisarGslcErrorCode("UNKNOWN_ERROR"), false);
  assert.equal(isNisarGslcAllErrorCode("UNKNOWN_ERROR"), false);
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
      schema_version: 1,
      epsg: 32645,
      origin_m: [499_990, 3_100_010],
      pixel_scale_m: [40, 40],
      output_shape: [256, 256],
      overlap_ratio: 0.94,
      wavelength_m: 0.2384035,
      pass_direction: "ASCENDING",
      frequency: "A",
      polarization: "HH",
      master_date: "20260112",
      secondary_date: "20260124",
      temporal_baseline_days: 12,
      wgs84_bbox: [87.0, 28.0, 87.2, 28.2],
      valid_pixel_ratio: 0.96,
      mean_coherence: 0.78,
      goldstein_mean_alpha: 0.45,
      unwrap_qc: {
        unwrapper: "mcf",
        unwrap_method: "mcf",
        unwrapped_valid_ratio: 0.95,
        residue_count: 12,
        residue_density: 0.0002,
        connected_components: 1,
        main_component_ratio: 1.0,
        re_wrapped_rmse_rad: 0.012,
        reference_pixel: [128, 128],
        reference_latlon: [28.1, 87.1],
        reference_wrapped_phase_rad: 0.0,
        los_min_mm: -25.0,
        los_max_mm: 18.0,
        los_mean_mm: -1.2,
        los_p98_abs_mm: 22.5,
      },
      mintpy_pair_stem: "NISAR_20260112T001530_20260124T001530_A_HHP012",
      warnings: [],
      total_elapsed_ms: 420,
      artifacts: [],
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

  const mockCancel: NisarGslcCancelResponse = { cancelled: true };

  const transport: NisarGslcTransport = {
    invoke: async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
      calls.push({ command, args });
      if (command === "preflight_nisar_gslc_pair") return mockPreflight as T;
      if (command === "run_nisar_gslc_pair") return mockPair as T;
      if (command === "run_nisar_gslc_sbas") return mockSbas as T;
      if (command === "cancel_nisar_gslc_job") return mockCancel as T;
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
  assert.deepEqual(pair.qc_report.output_shape, [256, 256]);
  assert.deepEqual(pair.qc_report.pixel_scale_m, [40, 40]);
  assert.equal(pair.qc_report.valid_pixel_ratio, 0.96);
  assert.equal(pair.qc_report.unwrap_qc.unwrap_method, "mcf");
  assert.equal(calls[1]?.command, "run_nisar_gslc_pair");

  const sbas = await runNisarGslcSbas(
    {
      epoch_h5_paths: ["/data/e1.h5", "/data/e2.h5", "/data/e3.h5"],
      frequency: "B",
      polarization: "VV",
      conda_env_path: "/opt/conda/envs/eostage-insar",
      goldstein_enabled: true,
      k_nearest: 2,
      resume_skip_valid: true,
    },
    transport,
  );
  assert.equal(sbas.pair_count, 3);
  assert.equal(calls[2]?.command, "run_nisar_gslc_sbas");

  const cancelled = await cancelNisarGslcJob({ project_id: "proj-1" }, transport);
  assert.equal(cancelled.cancelled, true);
  assert.equal(calls[3]?.command, "cancel_nisar_gslc_job");
});

test("fail-closed client validation rejects cross-pol, out-of-range WGS84 AOI, and blank SBAS paths", async () => {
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
    (err: unknown) => extractNisarGslcErrorCode(err) === "NISAR_GSLC_POL_UNSUPPORTED",
  );

  await assert.rejects(
    () =>
      preflightNisarGslcPair(
        {
          master_h5: "/data/m.h5",
          secondary_h5: "/data/s.h5",
          frequency: "A",
          polarization: "HH",
          aoi_wgs84_bbox: [-190, 10, 10, 20],
        },
        noopTransport,
      ),
    (err: unknown) => extractNisarGslcErrorCode(err) === "NISAR_GSLC_INVALID_AOI",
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

  await assert.rejects(
    () =>
      runNisarGslcSbas(
        {
          epoch_h5_paths: ["/data/e1.h5", "   "],
          frequency: "A",
          polarization: "HH",
        },
        noopTransport,
      ),
    /non-empty/,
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

test("NISAR GSLC streaming defaults, worker count calculation, and fail-closed tile validation", () => {
  assert.equal(NISAR_GSLC_STREAMING_DEFAULTS.tile_size, 2048);
  assert.equal(NISAR_GSLC_STREAMING_DEFAULTS.tile_overlap, 128);
  assert.equal(NISAR_GSLC_STREAMING_DEFAULTS.ram_budget_mb, 2048);
  assert.equal(NISAR_GSLC_STREAMING_DEFAULTS.unwrapper_backend, "rust_mcf_tile");

  assert.equal(computeTiledUnwrapWorkerCount(1024, 8), 2);
  assert.equal(computeTiledUnwrapWorkerCount(2048, 8), 4);
  assert.equal(computeTiledUnwrapWorkerCount(8192, 6), 6);
  assert.equal(computeTiledUnwrapWorkerCount(512, 8), 1);

  assert.doesNotThrow(() =>
    assertValidStreamingOptions({
      streaming_mode: true,
      tile_size: 2048,
      tile_overlap: 128,
      ram_budget_mb: 4096,
      unwrapper_backend: "snaphu_tile",
    }),
  );

  assert.throws(
    () => assertValidStreamingOptions({ tile_size: 256 }),
    /NISAR_GSLC_INVALID_INPUT/,
  );
  assert.throws(
    () => assertValidStreamingOptions({ tile_size: 512, tile_overlap: 256 }),
    /NISAR_GSLC_INVALID_INPUT/,
  );
  assert.throws(
    () => assertValidStreamingOptions({ ram_budget_mb: 256 }),
    /NISAR_GSLC_INVALID_INPUT/,
  );
});

test("planNisarSbasNetwork sorts unsorted epochs chronologically and forms k_nearest=1 chain (not star)", () => {
  const plan = planNisarSbasNetwork(
    [
      { path: "/data/NISAR_20260125.h5", date: "20260125" },
      { path: "/data/NISAR_20260101.h5", date: "20260101" },
      { path: "/data/NISAR_20260113.h5", date: "20260113" },
    ],
    60,
    1,
  );
  assert.deepEqual(
    plan.epochs.map((e) => e.dateLabel),
    ["20260101", "20260113", "20260125"],
  );
  assert.equal(plan.pairs.length, 2);
  assert.deepEqual(
    plan.pairs.map((p) => [p.referenceDate, p.secondaryDate]),
    [
      ["20260101", "20260113"],
      ["20260113", "20260125"],
    ],
  );
  assert.equal(plan.connectedComponents, 1);
});

test("planNisarSbasNetwork reports 0 pairs and disconnected components when epochs exceed max_temporal_baseline_days", () => {
  const plan = planNisarSbasNetwork(
    [
      { path: "/data/NISAR_20260101.h5", date: "20260101" },
      { path: "/data/NISAR_20260401.h5", date: "20260401" },
      { path: "/data/NISAR_20260701.h5", date: "20260701" },
    ],
    30,
    3,
  );
  assert.equal(plan.pairs.length, 0);
  assert.equal(plan.connectedComponents, 3);
});
