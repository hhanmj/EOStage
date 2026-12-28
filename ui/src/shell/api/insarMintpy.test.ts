import test from "node:test";
import assert from "node:assert/strict";
import {
  applyInsarPipelineEvent,
  insarMintpyApplyCorrections,
  insarMintpyExport,
  insarMintpyListOperators,
  insarMintpyProbe,
  insarMintpyQueryPixel,
  normalizePipelineLogStage,
  resolveNisarPipelineOptions,
  resolvePipelineTargetSourceKind,
  setInsarMintpyTestAdapterForTests,
  willShapefileExceedDbfLimit,
} from "./insarMintpy.ts";

test("willShapefileExceedDbfLimit respects 7 fixed + 248 max epochs = 255 ceiling", () => {
  assert.equal(willShapefileExceedDbfLimit(248), false);
  assert.equal(willShapefileExceedDbfLimit(249), true);
  assert.equal(willShapefileExceedDbfLimit(250), true);
});

test("resolveNisarPipelineOptions isolates non-NISAR targets and honors overrides", () => {
  const dirtyState = {
    applyIonosphere: false,
    frequency: "B" as const,
    polarization: "HV",
  };
  // HyP3 target must NEVER inherit stale NISAR fields.
  assert.deepEqual(resolveNisarPipelineOptions("hyp3", dirtyState, { nisar_frequency: "B" }), {});
  assert.deepEqual(resolveNisarPipelineOptions(null, dirtyState), {});

  // NISAR target uses state when no overrides supplied.
  assert.deepEqual(resolveNisarPipelineOptions("nisar_gunw", dirtyState), {
    nisar_apply_ionosphere_correction: false,
    nisar_frequency: "B",
    nisar_polarization: "HV",
  });

  // Explicit overrides take precedence and AUTO maps to null.
  assert.deepEqual(
    resolveNisarPipelineOptions("nisar_gunw", dirtyState, {
      nisar_apply_ionosphere_correction: true,
      nisar_frequency: "frequencyA",
      nisar_polarization: "auto",
    }),
    {
      nisar_apply_ionosphere_correction: true,
      nisar_frequency: "A",
      nisar_polarization: null,
    },
  );
});

test("resolvePipelineTargetSourceKind never leaks classic activeStack into Workbench runs", () => {
  // Workbench SOP-02 S1 run with null overrideManifestId while classic activeStack is NISAR.
  const sop02Target = resolvePipelineTargetSourceKind({
    invokedFromWorkbench: true,
    resolvedStackSourceKind: null,
    projectL2Engine: "rust_local",
    activeStackSourceKind: "nisar_gunw",
  });
  assert.equal(sop02Target, null);
  assert.deepEqual(
    resolveNisarPipelineOptions(sop02Target, {
      applyIonosphere: false,
      frequency: "B",
      polarization: "HV",
    }),
    {},
  );

  // Workbench SOP-04 nisar_l2_local run with null overrideManifestId while classic activeStack is HyP3.
  const sop04NisarTarget = resolvePipelineTargetSourceKind({
    invokedFromWorkbench: true,
    resolvedStackSourceKind: null,
    projectL2Engine: "nisar_l2_local",
    activeStackSourceKind: "hyp3",
  });
  assert.equal(sop04NisarTarget, "nisar_gunw");
  assert.deepEqual(
    resolveNisarPipelineOptions(sop04NisarTarget, {
      applyIonosphere: true,
      frequency: "A",
      polarization: "AUTO",
    }),
    {
      nisar_apply_ionosphere_correction: true,
      nisar_frequency: "A",
      nisar_polarization: null,
    },
  );

  // Classic tab run still reads activeStack.
  assert.equal(
    resolvePipelineTargetSourceKind({
      invokedFromWorkbench: false,
      resolvedStackSourceKind: null,
      projectL2Engine: null,
      activeStackSourceKind: "nisar_gunw",
    }),
    "nisar_gunw",
  );

  // adapt_nisar_gunw maps to workspace_prepare stage/log bucket.
  assert.equal(normalizePipelineLogStage("adapt_nisar_gunw"), "workspace_prepare");
});

test("insarMintpy test adapter handles operator listing, probe, corrections, pixel, and export", async () => {
  setInsarMintpyTestAdapterForTests({
    listOperators: async () => [
      {
        id: "mintpy_sbas_inversion",
        display_name: "MintPy SBAS",
        category: "timeseries",
        source_kind: "builtin_conda_mintpy",
        installed: true,
        license_boundary: "GPLv3",
        summary: "SBAS",
        stage_names: ["load_data", "invert_network"],
      },
      {
        id: "external_snaphu_adapter",
        display_name: "SNAPHU",
        category: "unwrap",
        source_kind: "external_user_supplied",
        installed: false,
        license_boundary: "Non-bundled",
        summary: "External",
        stage_names: ["unwrap"],
      },
    ],
    probe: async (req) => ({
      ok: true,
      conda_env_prefix: "/mock/conda-mintpy",
      python_path: "/mock/conda-mintpy/bin/python",
      probe: {
        pair_count: 6,
        epoch_count: 5,
        epochs: ["20190610", "20190622"],
        has_common_overlap: true,
        needs_clip_align: false,
        crs_consistent: true,
        estimated_stack_mb: 12.5,
        conncomp_count: 6,
        water_mask_count: 6,
        mintpy_ready: true,
      },
    }),
    applyCorrections: async (req) => ({
      ok: true,
      deramp: req.deramp ?? "linear",
      troposphere: req.troposphere ?? "no",
      warnings: req.troposphere === "height_correlation" ? ["height warning"] : [],
    }),
    queryPixel: async (req) =>
      (req.row ?? 0) > 1000
        ? { ok: true, status: "out_of_bounds" }
        : { ok: true, status: "ok", velocity_mm_yr: 0.0 },
    exportResult: async (req) => ({
      ok: true,
      format: req.format,
      output_path: req.output_path,
    }),
  });

  try {
    const ops = await insarMintpyListOperators();
    assert.equal(ops.length, 2);
    assert.equal(ops[1]?.installed, false);

    const p = await insarMintpyProbe({ input_dir: "/abs/ridgecrest" });
    assert.equal(p.probe.pair_count, 6);

    const corr = await insarMintpyApplyCorrections({
      workspace_dir: "/abs/ws",
      deramp: "linear",
      troposphere: "height_correlation",
      topographic_residual: true,
    });
    assert.equal((corr.warnings as string[]).length, 1);

    const zeroPx = await insarMintpyQueryPixel({ workspace_dir: "/abs/ws", row: 10, col: 10 });
    assert.equal(zeroPx.status, "ok");
    assert.equal(zeroPx.velocity_mm_yr, 0.0);

    const oobPx = await insarMintpyQueryPixel({ workspace_dir: "/abs/ws", row: 9999, col: 9999 });
    assert.equal(oobPx.status, "out_of_bounds");

    const exp = await insarMintpyExport({
      workspace_dir: "/abs/ws",
      format: "gpkg",
      output_path: "/abs/ws/out.gpkg",
    });
    assert.equal(exp.format, "gpkg");
  } finally {
    setInsarMintpyTestAdapterForTests(null);
  }
});

test("applyInsarPipelineEvent updates lifecycle, caps logs at 200, and isolates workspaces", () => {
  const ws = "/data/ws/hefei";
  let st = applyInsarPipelineEvent(
    null,
    {
      type: "run_started",
      run_id: "run-1",
      workspace_dir: ws,
      total_steps: 5,
      timestamp: "2026-11-27T01:00:00Z",
    },
    ws,
  );
  assert.equal(st?.run_id, "run-1");
  assert.equal(st?.state, "running");

  // Cross-workspace event must be ignored
  const ignoredWs = applyInsarPipelineEvent(
    st,
    {
      type: "step_started",
      run_id: "run-other",
      workspace_dir: "/data/ws/other",
      step: "invert_network",
      step_index: 5,
      timestamp: "2026-11-27T01:00:01Z",
    },
    ws,
  );
  assert.equal(ignoredWs?.current_step, "probe");

  // Stale run_id for same workspace must be ignored
  const ignoredRun = applyInsarPipelineEvent(
    st,
    {
      type: "step_started",
      run_id: "run-old",
      workspace_dir: ws,
      step: "invert_network",
      step_index: 5,
      timestamp: "2026-11-27T01:00:01Z",
    },
    ws,
  );
  assert.equal(ignoredRun?.current_step, "probe");

  st = applyInsarPipelineEvent(
    st,
    {
      type: "step_started",
      run_id: "run-1",
      workspace_dir: ws,
      step: "load_data",
      step_index: 1,
      timestamp: "2026-11-27T01:00:02Z",
    },
    ws,
  );
  assert.equal(st?.current_step, "load_data");

  // Cap logs at 200 lines
  const manyLines = Array.from({ length: 240 }, (_, i) => `log-${i}`);
  st = applyInsarPipelineEvent(
    st,
    {
      type: "activity_delta",
      run_id: "run-1",
      workspace_dir: ws,
      step: "load_data",
      log_lines: manyLines,
      timestamp: "2026-11-27T01:00:03Z",
    },
    ws,
  );
  assert.equal(st?.logs_tail.length, 200);
  assert.equal(st?.logs_tail[0], "log-40");
  assert.equal(st?.logs_tail[199], "log-239");

  st = applyInsarPipelineEvent(
    st,
    {
      type: "step_finished",
      run_id: "run-1",
      workspace_dir: ws,
      step: "load_data",
      status: "completed",
      duration_ms: 420,
      fingerprint: "fp1234",
      skipped_cached: false,
      timestamp: "2026-11-27T01:00:04Z",
    },
    ws,
  );
  assert.equal(st?.stages.length, 1);
  assert.equal(st?.stages[0]?.step, "load_data");

  st = applyInsarPipelineEvent(
    st,
    {
      type: "run_error",
      run_id: "run-1",
      workspace_dir: ws,
      step: "invert_network",
      error: {
        code: "INSAR_DISCONNECTED_NETWORK",
        summary: "disconnected",
        actionable_fix: "lower coherence",
      },
      cancelled: false,
      timestamp: "2026-11-27T01:00:05Z",
    },
    ws,
  );
  assert.equal(st?.state, "failed");
  assert.equal(st?.error?.code, "INSAR_DISCONNECTED_NETWORK");
});

test("applyInsarPipelineEvent attributes logs_by_step cleanly across substages", () => {
  const ws = "/data/ws/mexico";
  let st = applyInsarPipelineEvent(
    null,
    {
      type: "run_started",
      run_id: "run-2",
      workspace_dir: ws,
      total_steps: 6,
      timestamp: "2026-12-22T01:00:00Z",
    },
    ws,
  );
  st = applyInsarPipelineEvent(
    st,
    {
      type: "activity_delta",
      run_id: "run-2",
      workspace_dir: ws,
      step: "probe",
      log_lines: ["probing stack"],
      timestamp: "2026-12-22T01:00:01Z",
    },
    ws,
  );
  st = applyInsarPipelineEvent(
    st,
    {
      type: "activity_delta",
      run_id: "run-2",
      workspace_dir: ws,
      step: "clip_align",
      log_lines: ["clipping raster"],
      timestamp: "2026-12-22T01:00:02Z",
    },
    ws,
  );
  st = applyInsarPipelineEvent(
    st,
    {
      type: "activity_delta",
      run_id: "run-2",
      workspace_dir: ws,
      step: "apply_corrections",
      log_lines: ["deramping velocity"],
      timestamp: "2026-12-22T01:00:03Z",
    },
    ws,
  );
  assert.deepEqual(st?.logs_by_step, [
    { step: "workspace_prepare", line: "probing stack" },
    { step: "workspace_prepare", line: "clipping raster" },
    { step: "post_process", line: "deramping velocity" },
  ]);
});
