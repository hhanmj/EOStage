import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import { MESSAGES } from "../i18n/locales.ts";
import { formatPixelSeriesTsv } from "./insarMintpyPlot.ts";
import {
  INSAR_TS_INVARIANT_CODES,
  buildAuditInvariantsPayload,
  buildProfilePathSegments,
  buildQueryPointPayload,
  buildQueryProfilePayload,
  buildWorkspaceSummaryPayload,
  escapeCsvStringCell,
  extractFirstValidStepDate,
  extractShellErrorText,
  formatPointSeriesCsv,
  formatProfileSamplesCsv,
  insarTsAuditInvariants,
  insarTsQueryPoint,
  insarTsQueryProfile,
  insarTsWorkspaceSummary,
  isBoundsAuthError,
  isFiniteNumber,
  isWorkspaceConfinementError,
  normalizePointResponse,
  normalizeProfileResponse,
  normalizeYyyyMmDd,
  resolveAuthorizedTsTarget,
  resolveAuthorizedTsTargetWithMovedFallback,
  resolveMintpyRelDir,
  sanitizeProfileCsvFilename,
  setInsarTsTestAdapterForTests,
  type InsarTsQueryPointResponse,
  type InsarTsQueryProfileResponse,
} from "./insarTsBridge.ts";

test.afterEach(() => {
  setInsarTsTestAdapterForTests(null);
});

test("isFiniteNumber strictly preserves 0 and rejects null/undefined/NaN/Infinity", () => {
  assert.equal(isFiniteNumber(0), true);
  assert.equal(isFiniteNumber(-0), true);
  assert.equal(isFiniteNumber(0.0), true);
  assert.equal(isFiniteNumber(null), false);
  assert.equal(isFiniteNumber(undefined), false);
  assert.equal(isFiniteNumber(Number.NaN), false);
  assert.equal(isFiniteNumber(Number.POSITIVE_INFINITY), false);
  assert.equal(isFiniteNumber("0"), false);
});

test("normalizeYyyyMmDd validates Gregorian dates strictly", () => {
  assert.equal(normalizeYyyyMmDd("20240115"), "20240115");
  assert.equal(normalizeYyyyMmDd("2024-02-29"), "20240229");
  assert.equal(normalizeYyyyMmDd("1900-01-01"), "19000101");
  assert.equal(normalizeYyyyMmDd("2100-12-31"), "21001231");
  assert.equal(normalizeYyyyMmDd("2101-01-01"), null);
  assert.equal(normalizeYyyyMmDd("21991231"), null);
  assert.equal(normalizeYyyyMmDd("2024x02x29!"), null);
  assert.equal(normalizeYyyyMmDd("2023-02-29"), null);
  assert.equal(normalizeYyyyMmDd("20241301"), null);
  assert.equal(normalizeYyyyMmDd("202401"), null);
  assert.equal(normalizeYyyyMmDd(""), null);
  assert.equal(extractFirstValidStepDate("bad, 2024-06-15, 20250101"), "20240615");
  assert.equal(extractFirstValidStepDate("invalid only"), null);
});

test("resolveMintpyRelDir and resolveAuthorizedTsTarget fail closed without substituting mintpy", () => {
  assert.equal(resolveMintpyRelDir("/ws/project", "/ws/project/mintpy"), "mintpy");
  assert.equal(resolveMintpyRelDir("/ws/project", "/ws/project/sub/mintpy"), "sub/mintpy");
  assert.equal(resolveMintpyRelDir("/ws/project", "mintpy_run2"), "mintpy_run2");
  assert.equal(resolveMintpyRelDir("/ws/project", "/ws/project"), ".");
  assert.equal(resolveMintpyRelDir("/ws/project", "../escape"), null);
  assert.equal(resolveMintpyRelDir("/ws/project", "/other/dir/mintpy"), null);
  assert.equal(resolveMintpyRelDir("/ws/project", null), "mintpy");

  assert.deepEqual(
    resolveAuthorizedTsTarget(
      "/v2/proj/04_Inversion_Runs/run1",
      "/v2/proj/04_Inversion_Runs/run1/mintpy",
      ["/v2/proj"],
    ),
    {
      workspace_dir: "/v2/proj",
      mintpy_rel_dir: "04_Inversion_Runs/run1/mintpy",
    },
  );
  assert.deepEqual(
    resolveAuthorizedTsTarget(
      "/project/r",
      "mintpy",
      ["/project"],
    ),
    {
      workspace_dir: "/project",
      mintpy_rel_dir: "r/mintpy",
    },
  );
  assert.deepEqual(
    resolveAuthorizedTsTarget(
      "/project/r",
      ".",
      ["/project"],
    ),
    {
      workspace_dir: "/project",
      mintpy_rel_dir: "r",
    },
  );
  assert.deepEqual(
    resolveAuthorizedTsTarget(
      "/project/r",
      ".",
      [],
    ),
    {
      workspace_dir: "/project/r",
      mintpy_rel_dir: ".",
    },
  );
  assert.equal(resolveMintpyRelDir("/project/r", "."), ".");
  assert.equal(
    resolveAuthorizedTsTarget(
      "/project/r",
      "../escape",
      ["/project"],
    ),
    null,
  );
  assert.equal(
    resolveAuthorizedTsTarget(
      "/v2/proj/04_Inversion_Runs/run1",
      "/other/root/derived",
      ["/v2/proj"],
    ),
    null,
  );
  assert.equal(
    resolveAuthorizedTsTarget(
      "/standalone/ws",
      "/other/derived",
      [],
    ),
    null,
  );
});

test("resolveAuthorizedTsTargetWithMovedFallback recovers stale absolute mintpy_dir only when opted in", () => {
  // Without opt-in, stays strictly fail-closed.
  assert.equal(
    resolveAuthorizedTsTargetWithMovedFallback(
      "/new/copied_ws",
      "/old/machine_ws/mintpy",
      [],
    ),
    null,
  );
  // With opt-in (Step 05 verified overview loaded), recovers strictly inside workspace.
  assert.deepEqual(
    resolveAuthorizedTsTargetWithMovedFallback(
      "/new/copied_ws",
      "/old/machine_ws/mintpy",
      [],
      { allowMovedAbsoluteFallback: true },
    ),
    {
      workspace_dir: "/new/copied_ws",
      mintpy_rel_dir: "mintpy",
    },
  );
  // Relative parent traversal is NEVER recovered even when opted in.
  assert.equal(
    resolveAuthorizedTsTargetWithMovedFallback(
      "/new/copied_ws",
      "../escape/mintpy",
      [],
      { allowMovedAbsoluteFallback: true },
    ),
    null,
  );
  // Absolute path containing '..' segment is NEVER recovered.
  assert.equal(
    resolveAuthorizedTsTargetWithMovedFallback(
      "/new/copied_ws",
      "/old/../escape/mintpy",
      [],
      { allowMovedAbsoluteFallback: true },
    ),
    null,
  );
  // Nested inside a registered V2 root anchors back to that root.
  assert.deepEqual(
    resolveAuthorizedTsTargetWithMovedFallback(
      "/v2/proj/04_Inversion_Runs/run1",
      "/old/machine_ws/mintpy",
      ["/v2/proj"],
      { allowMovedAbsoluteFallback: true },
    ),
    {
      workspace_dir: "/v2/proj",
      mintpy_rel_dir: "04_Inversion_Runs/run1/mintpy",
    },
  );
  // dot R2 P1-1: copied runB under shared registered root /proj carrying stale
  // sibling /proj/runA/mintpy MUST bind to runB/mintpy (NEVER query sibling runA!).
  assert.equal(
    resolveAuthorizedTsTargetWithMovedFallback(
      "/proj/runB",
      "/proj/runA/mintpy",
      ["/proj"],
    ),
    null,
  );
  assert.deepEqual(
    resolveAuthorizedTsTargetWithMovedFallback(
      "/proj/runB",
      "/proj/runA/mintpy",
      ["/proj"],
      { allowMovedAbsoluteFallback: true },
    ),
    {
      workspace_dir: "/proj",
      mintpy_rel_dir: "runB/mintpy",
    },
  );
});

test("extractShellErrorText parses structured ShellError objects without [object Object]", () => {
  assert.equal(
    extractShellErrorText({ code: "INSAR_TS_ERROR", context: "INV-BOUNDS-007: denied" }),
    "INV-BOUNDS-007: denied",
  );
  assert.equal(
    extractShellErrorText({ code: "E_FAIL", message: "disk full" }),
    "E_FAIL: disk full",
  );
  assert.equal(
    extractShellErrorText({ error: "timeout" }),
    "timeout",
  );
  assert.equal(isBoundsAuthError({ code: "INSAR_TS_ERROR", context: "INV-BOUNDS-007: denied" }), true);
  assert.equal(isBoundsAuthError({ code: "OTHER", context: "nope" }), false);
  for (const tok of [
    "INV-BOUNDS-007",
    "WORKSPACE_UNAUTHORIZED",
    "SYMLINK_REJECTED",
    "PATH_TRAVERSAL",
    "OUTSIDE_WORKSPACE",
    "INSAR_WORKSPACE_DENIED",
    "INSAR_SYMLINK_REJECTED",
    "INSAR_TS_HOST_UNAVAILABLE",
  ]) {
    assert.equal(isWorkspaceConfinementError({ code: tok, message: "blocked" }), true, tok);
    assert.equal(isWorkspaceConfinementError({ code: "ERR", context: `${tok}: denied` }), true, tok);
  }
  assert.equal(isWorkspaceConfinementError({ code: "NETWORK_TIMEOUT", message: "timeout" }), false);
});

test("payload builders match Rust deny_unknown_fields contract, enforce coord exclusivity, and preserve zero values", () => {
  const latLonZero = buildQueryPointPayload({
    workspace_dir: "/tmp/ws",
    mintpy_rel_dir: "mintpy",
    lat: 0,
    lon: 0,
    fit_model: "linear_step",
    step_date: "2024-06-01",
    compare_ref_lat: 0,
    compare_ref_lon: 0,
  });
  assert.deepEqual(latLonZero, {
    workspace_dir: "/tmp/ws",
    mintpy_rel_dir: "mintpy",
    lat: 0,
    lon: 0,
    fit_model: "linear_step",
    step_date: "20240601",
    compare_ref_lat: 0,
    compare_ref_lon: 0,
  });
  assert.equal("row" in latLonZero, false);
  assert.equal("col" in latLonZero, false);
  assert.equal("conda_env_path" in latLonZero, false);

  const rowColZero = buildQueryPointPayload({
    workspace_dir: "/tmp/ws",
    mintpy_rel_dir: "mintpy",
    row: 0,
    col: 0,
    fit_model: "linear",
  });
  assert.deepEqual(rowColZero, {
    workspace_dir: "/tmp/ws",
    mintpy_rel_dir: "mintpy",
    row: 0,
    col: 0,
    fit_model: "linear",
  });
  assert.equal("lat" in rowColZero, false);
  assert.equal("lon" in rowColZero, false);

  // Strict XOR: reject BOTH (lat,lon)+(row,col) and incomplete/missing pairs.
  assert.throws(
    () =>
      buildQueryPointPayload({
        workspace_dir: "/tmp/ws",
        mintpy_rel_dir: "mintpy",
        lat: 39.9,
        lon: 116.4,
        row: 10,
        col: 20,
      }),
    /INVALID_COORDS/,
  );
  assert.throws(
    () =>
      buildQueryPointPayload({
        workspace_dir: "/tmp/ws",
        mintpy_rel_dir: "mintpy",
        lat: 39.9,
      }),
    /INVALID_COORDS/,
  );
  assert.throws(
    () =>
      buildQueryPointPayload({
        workspace_dir: "/tmp/ws",
        mintpy_rel_dir: "mintpy",
      }),
    /INVALID_COORDS/,
  );

  const profPayload = buildQueryProfilePayload({
    workspace_dir: "/tmp/ws",
    mintpy_rel_dir: "mintpy",
    start_lat: 0,
    start_lon: 0,
    end_lat: 1,
    end_lon: 1,
    n_samples: 999,
    swath_width_m: 0,
    epoch_date: "2025-01-01",
  });
  assert.equal(profPayload.n_samples, 512);
  assert.equal(profPayload.swath_width_m, 0);
  assert.equal(profPayload.start_lat, 0);
  assert.equal(profPayload.start_lon, 0);
  assert.equal(profPayload.epoch_date, "20250101");

  const profMin = buildQueryProfilePayload({
    workspace_dir: "/tmp/ws",
    mintpy_rel_dir: "mintpy",
    start_lat: 10,
    start_lon: 20,
    end_lat: 11,
    end_lon: 21,
    n_samples: 1,
    swath_width_m: 99999,
  });
  assert.equal(profMin.n_samples, 2);
  assert.equal(profMin.swath_width_m, 5000);
  assert.equal("epoch_date" in profMin, false);

  const sumPayload = buildWorkspaceSummaryPayload({
    workspace_dir: "/tmp/ws",
    mintpy_rel_dir: "mintpy",
  });
  assert.deepEqual(sumPayload, { workspace_dir: "/tmp/ws", mintpy_rel_dir: "mintpy" });

  const auditPayload = buildAuditInvariantsPayload({
    workspace_dir: "/tmp/ws",
    mintpy_rel_dir: "mintpy",
    compare_mintpy_rel_dir: "mintpy_desc",
    max_adjacent_gradient_mm_per_px: 0,
  });
  assert.deepEqual(auditPayload, {
    workspace_dir: "/tmp/ws",
    mintpy_rel_dir: "mintpy",
    compare_mintpy_rel_dir: "mintpy_desc",
    max_adjacent_gradient_mm_per_px: 0,
  });
});

test("normalizePointResponse preserves finite 0.0 values and explicit statuses", () => {
  const zeroResp = normalizePointResponse({
    status: "ok",
    row: 0,
    col: 0,
    lat: 0,
    lon: 0,
    unit: "mm",
    los_sign: "positive_toward_satellite",
    wavelength_m: 0.05546576,
    orbit_direction: "ascending",
    compare_reference_applied: false,
    velocity_mm_yr: 0,
    velocity_std_mm_yr: 0,
    fitted_velocity_mm_yr: 0,
    seasonal_amplitude_mm: 0,
    step_offset_mm: 0,
    temporal_coherence: 0,
    dem_height_m: 0,
    fit_model: "linear_step",
    fit_rms_mm: 0,
    dates: ["20240101", "20240701"],
    raw_mm: [0, 0],
    corrected_mm: [0, 0],
    fitted_mm: [0, 0],
    residual_mm: [0, 0],
    invariant_flags: [],
  });
  assert.equal(zeroResp.status, "ok");
  assert.equal(zeroResp.row, 0);
  assert.equal(zeroResp.col, 0);
  assert.equal(zeroResp.velocity_mm_yr, 0);
  assert.equal(zeroResp.fitted_velocity_mm_yr, 0);
  assert.equal(zeroResp.seasonal_amplitude_mm, 0);
  assert.equal(zeroResp.step_offset_mm, 0);
  assert.equal(zeroResp.temporal_coherence, 0);
  assert.equal(zeroResp.dem_height_m, 0);
  assert.equal(zeroResp.fit_rms_mm, 0);
  assert.deepEqual(zeroResp.corrected_mm, [0, 0]);

  assert.equal(normalizePointResponse({ status: "masked_nodata" }).status, "masked_nodata");
  assert.equal(normalizePointResponse({ status: "out_of_bounds" }).status, "out_of_bounds");
});

test("buildProfilePathSegments breaks SVG path across invalid/masked gaps", () => {
  const path = buildProfilePathSegments([
    { x: 0, y: 10, valid: true },
    { x: 10, y: 20, valid: true },
    { x: 20, y: null, valid: false },
    { x: 30, y: 15, valid: false },
    { x: 40, y: 30, valid: true },
    { x: 50, y: 25, valid: true },
  ]);
  assert.equal(path, "M0.0,10.0 L10.0,20.0 M40.0,30.0 L50.0,25.0");
  assert.equal((path.match(/M/g) ?? []).length, 2);
});

test("formatProfileSamplesCsv preserves 0.0 and emits empty cells for masked samples", () => {
  const profile: InsarTsQueryProfileResponse = normalizeProfileResponse({
    status: "ok",
    unit: "mm",
    los_sign: "positive_toward_satellite",
    swath_width_m: 0,
    total_distance_km: 1.5,
    nyquist_gradient_mm_per_px: 13.866,
    max_adjacent_gradient_mm_per_px: 15.2,
    aliasing_warning_count: 1,
    samples: [
      {
        index: 0,
        distance_km: 0,
        lat: 39.9,
        lon: 116.4,
        row: 10,
        col: 20,
        valid: true,
        velocity_mm_yr: 0,
        velocity_std_mm_yr: 0.5,
        cumulative_disp_mm: 0,
        temporal_coherence: 0.91,
        dem_height_m: 0,
        adjacent_gradient_mm_per_px: 0,
        aliasing_risk: "none",
      },
      {
        index: 1,
        distance_km: 0.75,
        lat: 39.91,
        lon: 116.41,
        row: 11,
        col: 21,
        valid: false,
        velocity_mm_yr: null,
        velocity_std_mm_yr: null,
        cumulative_disp_mm: null,
        temporal_coherence: null,
        dem_height_m: null,
        adjacent_gradient_mm_per_px: null,
        aliasing_risk: "none",
      },
      {
        index: 2,
        distance_km: 1.5,
        lat: 39.92,
        lon: 116.42,
        row: 12,
        col: 22,
        valid: true,
        velocity_mm_yr: -18.5,
        velocity_std_mm_yr: 1.2,
        cumulative_disp_mm: -22.5,
        temporal_coherence: 0.82,
        dem_height_m: 120.5,
        adjacent_gradient_mm_per_px: 15.2,
        aliasing_risk: "exceeded",
      },
    ],
    invariant_flags: [],
  });
  const csv = formatProfileSamplesCsv(profile);
  const lines = csv.split("\n");
  assert.equal(lines.length, 5);
  assert.match(lines[0], /# EOStage Profile Transect/);
  assert.match(lines[0], /requested_swath_width_m=0/);
  assert.equal(
    lines[2],
    "0,0.0000,39.900000,116.400000,10,20,true,0.0000,0.5000,0.000,0.9100,0.00,0.000,none",
  );
  assert.equal(
    lines[3],
    "1,0.7500,39.910000,116.410000,11,21,false,,,,,,,none",
  );
  assert.equal(
    lines[4],
    "2,1.5000,39.920000,116.420000,12,22,true,-18.5000,1.2000,-22.500,0.8200,120.50,15.200,exceeded",
  );

  // Empty fittedMm in TSV clipboard helper must emit empty fit/residual cells (never fit=corr, res=0).
  const emptyFitTsv = formatPixelSeriesTsv({
    row: 1,
    col: 2,
    dates: ["20240101", "20240701"],
    rawMm: [0, -5],
    correctedMm: [0, -6],
    fittedMm: [],
  });
  const tsvLines = emptyFitTsv.split("\n");
  assert.equal(tsvLines[2], "20240101\t0.00\t0.00\t\t\tnormal");
  assert.equal(tsvLines[3], "20240701\t-5.00\t-6.00\t\t\tnormal");

  assert.equal(escapeCsvStringCell("=SUM(1,2)"), `"'=SUM(1,2)"`);
  assert.equal(escapeCsvStringCell("safe,value"), `"safe,value"`);
  assert.equal(sanitizeProfileCsvFilename("../bad/epoch"), "eostage_profile_latest.csv");
  assert.equal(sanitizeProfileCsvFilename("2025-01-01"), "eostage_profile_20250101.csv");

  const ptCsv = formatPointSeriesCsv({
    row: 0,
    col: 0,
    lat: 0,
    lon: 0,
    fitModel: "linear_step",
    stepDate: "20240601",
    losSign: "positive_toward_satellite",
    wavelengthM: 0.05546576,
    orbitDirection: "ascending",
    compareReferenceApplied: true,
    dates: ["20240101", "20240701"],
    rawMm: [0, -5],
    correctedMm: [0, -6],
    fittedMm: [],
  });
  const ptLines = ptCsv.split("\n");
  assert.match(ptLines[0], /fit_model=linear_step/);
  assert.match(ptLines[0], /step_date=20240601/);
  assert.equal(ptLines[2], "20240101,0.000,0.000,,");
  assert.equal(ptLines[3], "20240701,-5.000,-6.000,,");
});

test("bridge test adapter invokes all 4 co-sourced operations cleanly", async () => {
  const seen: string[] = [];
  setInsarTsTestAdapterForTests({
    queryPoint: async (req) => {
      seen.push(`point:${req.mintpy_rel_dir}:${req.fit_model}`);
      return {
        status: "ok",
        unit: "mm",
        los_sign: "positive_toward_satellite",
        compare_reference_applied: false,
        fit_model: req.fit_model ?? "linear",
        dates: ["20240101"],
        raw_mm: [0],
        corrected_mm: [0],
        fitted_mm: [0],
        residual_mm: [0],
        invariant_flags: [],
      } as InsarTsQueryPointResponse;
    },
    queryProfile: async (req) => {
      seen.push(`profile:${req.n_samples}:${req.swath_width_m}`);
      return {
        status: "ok",
        unit: "mm",
        los_sign: "positive_toward_satellite",
        swath_width_m: req.swath_width_m ?? 0,
        total_distance_km: 1,
        nyquist_gradient_mm_per_px: 13.866,
        aliasing_warning_count: 0,
        samples: [],
        invariant_flags: [],
      };
    },
    workspaceSummary: async (req) => {
      seen.push(`summary:${req.mintpy_rel_dir}`);
      return {
        files_present: {
          velocity_h5: true,
          timeseries_h5: true,
          timeseries_base_h5: false,
          temporal_coherence_h5: true,
          mask_h5: true,
          geometry_h5: true,
        },
        grid: { n_rows: 100, n_cols: 120 },
        sensor: { los_sign: "positive_toward_satellite" },
        temporal: { epoch_count: 10 },
        reference_pixel: { valid: true },
        velocity_stats_mm_yr: { valid_pixels: 9000, total_pixels: 12000, valid_ratio: 0.75 },
        temporal_coherence_stats: { p50: 0.85 },
        invariant_flags: [],
      };
    },
    auditInvariants: async (req) => {
      seen.push(`audit:${req.mintpy_rel_dir}`);
      return {
        overall_status: "pass",
        pass_count: 7,
        info_count: 0,
        warn_count: 0,
        fail_count: 0,
        checks: [],
        invariant_flags: [],
      };
    },
  });

  await insarTsQueryPoint({
    workspace_dir: "/tmp/ws",
    mintpy_rel_dir: "mintpy",
    row: 0,
    col: 0,
    fit_model: "linear_step",
    step_date: "20240601",
  });
  await insarTsQueryProfile({
    workspace_dir: "/tmp/ws",
    mintpy_rel_dir: "mintpy",
    start_lat: 39.9,
    start_lon: 116.4,
    end_lat: 40.0,
    end_lon: 116.5,
  });
  await insarTsWorkspaceSummary({ workspace_dir: "/tmp/ws", mintpy_rel_dir: "mintpy" });
  await insarTsAuditInvariants({ workspace_dir: "/tmp/ws", mintpy_rel_dir: "mintpy" });

  assert.deepEqual(seen, [
    "point:mintpy:linear_step",
    "profile:64:0",
    "summary:mintpy",
    "audit:mintpy",
  ]);
});

test("bridge invariant codes and operations stay aligned with contracts/v3/insar-ts-inspection.v1.json", () => {
  const schemaPath = new URL("../../../contracts/v3/insar-ts-inspection.v1.json", import.meta.url);
  const schema = JSON.parse(fs.readFileSync(schemaPath, "utf8")) as {
    $defs: { InvariantCode: { enum: string[] } };
    properties: {
      operations: {
        properties: Record<string, { properties: { ipc_command: { const: string } } }>;
      };
    };
  };
  assert.deepEqual([...INSAR_TS_INVARIANT_CODES], schema.$defs.InvariantCode.enum);
  const ops = schema.properties.operations.properties;
  assert.equal(ops.query_point.properties.ipc_command.const, "insar_ts_query_point");
  assert.equal(ops.query_profile.properties.ipc_command.const, "insar_ts_query_profile");
  assert.equal(ops.workspace_summary.properties.ipc_command.const, "insar_ts_workspace_summary");
  assert.equal(ops.audit_invariants.properties.ipc_command.const, "insar_ts_audit_invariants");
});

test("Slice 3b i18n keys exist across zh-CN, en, and ja with zero banned words", () => {
  const requiredKeys = [
    "tsTabPoint",
    "tsTabProfile",
    "inversionFitStep",
    "tsStepDateLabel",
    "tsSeasonalAmpLabel",
    "tsStepOffsetLabel",
    "tsLosSignToward",
    "tsLosSignAway",
    "tsLosSignUnknown",
    "tsLosSignMissing",
    "tsFitLegendLinear",
    "tsFitLegendSeasonal",
    "tsFitLegendStep",
    "tsStepDatePrompt",
    "tsPointStepCsvDone",
    "tsProfileEffectiveSwath",
    "tsInvariantUnchecked",
    "tsInvariantUnavailable",
    "tsStatusMaskedTitle",
    "tsStatusOobTitle",
    "tsProfileRunBtn",
    "tsProfileExportCsvBtn",
    "tsProfileAliasingHint",
    "tsAuditRunBtn",
    "invSign001Title",
    "invAlias002Title",
    "invCrs003Title",
    "invRef004Title",
    "invEpoch005Title",
    "invOrbit006Title",
    "invBounds007Title",
    "invValAssumedPositiveToward",
    "invValPositiveToward",
    "invValUnknown",
    "invValTrue",
    "invValFalse",
    "invValOrbitStruct",
    "invOrbitAscending",
    "invOrbitDescending",
    "invMsgAliasNoPairs",
    "invMsgSignDefault",
    "invMsgCrsNoCompanions",
    "invMsgCrsMismatch",
    "invMsgOrbitSingle",
    "invMsgOrbitDualMismatch",
    "invMsgRefMissingOrOob",
    "invMsgRefMaskAbsent",
    "invMsgRefResidual",
    "invMsgEpochInvalidDate",
    "invMsgEpochNonMonotonic",
    "invMsgEpochLengthMismatch",
    "invThreshRefInBounds",
    "invThreshRefUnmasked",
    "invThreshRefMaskPresent",
    "invThreshBoundsGridRange",
    "invRemOrbitDualDecomp",
    "inversionTropoUnknownNotRecorded",
    "inversionTropoUnknownReapplyBlocked",
    "step05DinsarEmptyTitle",
    "step05DinsarEmptyDesc",
    "step05DinsarEmptyCtaBtn",
    "weatherEra5AttributionArco",
    "weatherEra5AttributionEcmwf",
    "dinsarCoherenceThresholdLabel",
    "dinsarCoherenceThresholdTooltip",
  ] as const;

  for (const locale of ["zh-CN", "en", "ja"] as const) {
    const hyp3 = MESSAGES[locale].panels.hyp3 as Record<string, string>;
    for (const key of requiredKeys) {
      assert.equal(typeof hyp3[key], "string", `${locale}.panels.hyp3.${key} missing`);
      assert.ok(hyp3[key].trim().length > 0, `${locale}.panels.hyp3.${key} empty`);
      assert.doesNotMatch(hyp3[key], /脚印|足迹/, `${locale}.panels.hyp3.${key} has banned word`);
    }
  }
});
