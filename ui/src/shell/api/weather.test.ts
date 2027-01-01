import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import {
  CDS_API_KEYRING_SERVICE,
  MAX_CDS_KEY_UTF16_UNITS,
  WEATHER_CREDENTIALS_CHANGED_EVENT,
  buildGacosCrosscheckPayload,
  credentialClearCdsKey,
  credentialReadCdsStatus,
  credentialSaveCdsKey,
  extractCalendarYyyyMmDd,
  extractGranuleUtcTimestamps,
  extractWeatherErrorCode,
  formatWeatherError,
  isEpochTimestampExact,
  isValidWgs84Bbox,
  parseStagedEra5Json,
  parseStrictUtcTimestamp,
  resolveGacosRelDirFromCfg,
  scrubWeatherSecretText,
  setWeatherInvokerForTest,
  utmBoundsToWgs84Bbox,
  validateCdsApiKey,
  weatherCatalogStatus,
  weatherCrosscheckGacosEra5,
  weatherFetchInSarSounding,
  weatherListStagedEra5,
  weatherPlanAtmosphericQuery,
  weatherStageMintpyEra5,
} from "./weather.ts";

afterEach(() => {
  setWeatherInvokerForTest(null);
});

describe("weather API & PR #332 IPC contracts", () => {
  it("validates raw CDS API keys before trim and matches Rust rules", () => {
    assert.deepEqual(validateCdsApiKey(""), { ok: false, code: "CDS_CREDENTIAL_EMPTY" });
    assert.deepEqual(validateCdsApiKey("   "), { ok: false, code: "CDS_CREDENTIAL_EMPTY" });
    assert.deepEqual(validateCdsApiKey("abc\ndef"), { ok: false, code: "CDS_CREDENTIAL_CONTROL_CHAR" });
    assert.deepEqual(validateCdsApiKey("\rkey"), { ok: false, code: "CDS_CREDENTIAL_CONTROL_CHAR" });
    assert.deepEqual(validateCdsApiKey("key\0"), { ok: false, code: "CDS_CREDENTIAL_CONTROL_CHAR" });
    assert.deepEqual(validateCdsApiKey("\tkey"), { ok: false, code: "CDS_CREDENTIAL_CONTROL_CHAR" });
    assert.deepEqual(validateCdsApiKey("abc def"), { ok: false, code: "CDS_CREDENTIAL_WHITESPACE" });
    assert.deepEqual(validateCdsApiKey("a".repeat(MAX_CDS_KEY_UTF16_UNITS + 1)), {
      ok: false,
      code: "CDS_CREDENTIAL_TOO_LARGE",
    });
    const valid = validateCdsApiKey("  synthetic-cds-token-123  ");
    assert.equal(valid.ok, true);
  });

  it("invokes every PR #332 weather command with exact command and arg wrapper shapes", async () => {
    const calls: Array<{ command: string; args?: Record<string, unknown> }> = [];
    setWeatherInvokerForTest(async <T,>(command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args });
      if (command === "weather_catalog_status") {
        return {
          ok: true,
          datasets: [],
          cds_credentials: {
            configured: true,
            source: "keychain",
            keyring_service: CDS_API_KEYRING_SERVICE,
          },
          arco_era5_metadata_url: "https://example.invalid/.zmetadata",
          default_attribution: "ERA5",
        } as T;
      }
      if (command === "weather_plan_atmospheric_query") {
        return {
          ok: true,
          bbox: [10, 20, 11, 21],
          cds_bbox_nwse: [21, 10, 20, 11],
          epoch_routes: [],
          arco_epoch_count: 1,
          ecmwf_epoch_count: 0,
          cds_epoch_count: 0,
          estimated_total_bytes: 1024,
          cds_credential_configured: true,
          warnings: [],
          attribution: "ERA5",
        } as T;
      }
      if (command === "weather_fetch_insar_sounding") {
        return {
          ok: true,
          provider_tier: "arco_era5",
          provider_id: "arco_era5",
          plan_status: "metadata_probe_only",
          observations_decoded: false,
          observation_source: "metadata_probe_only",
          bytes_fetched: 512,
          estimated_chunk_bytes: 2048,
          epoch_count: 1,
          matched_variables: ["total_column_water_vapour"],
          missing_variables: [],
          tropo: {},
          warnings: [],
          attribution: "ERA5",
          retrieved_at_utc: "2026-01-01T00:00:00Z",
        } as T;
      }
      if (command === "weather_crosscheck_gacos_era5") {
        return {
          ok: true,
          workspace_id: "ws-1",
          era5_source: "staged_verified",
          stats: {
            sample_count: 1,
            pearson_r: 0.99,
            rmse_mm: 2.1,
            mean_bias_mm: 0.4,
            max_abs_diff_mm: 2.1,
            outlier_epoch_indices: [],
            outlier_threshold_mm: 25,
          },
          pairs: [],
          outlier_epochs: [],
          attribution: "ERA5",
        } as T;
      }
      if (command === "weather_list_staged_era5") {
        return {
          ok: true,
          workspace_id: "ws-1",
          entries: [],
          gacos_rel_dir: "GACOS",
          gacos_dir_outside_workspace: false,
          warnings: [],
        } as T;
      }
      if (command === "weather_stage_mintpy_era5") {
        return {
          ok: true,
          workspace_id: "ws-1",
          epoch_token_utc: "20250714_12",
          saved_path: "/ws/weather/ERA5/20250714_12.json",
          relative_path: "weather/ERA5/20250714_12.json",
          sidecar_path: "/ws/weather/ERA5/20250714_12.json.meta.json",
          sidecar_relative_path: "weather/ERA5/20250714_12.json.meta.json",
          filename: "20250714_12.json",
          bytes_written: 128,
          sha256: "abc",
          provider_id: "arco_era5",
          attribution: "ERA5",
          staged_at_utc: "2026-01-01T00:00:00Z",
        } as T;
      }
      if (command === "credential_status") {
        return {
          ok: true,
          cdse: "none",
          usgs: "none",
          earthdata: "none",
          earthdata_input: {},
          bhoonidhi: "none",
          opentopography: "none",
          gacos: "none",
          cds: "rc_file",
        } as T;
      }
      if (command === "credential_save_cds_key") {
        return {
          ok: true,
          removed: false,
          status: {
            ok: true,
            cdse: "none",
            usgs: "none",
            earthdata: "none",
            earthdata_input: {},
            bhoonidhi: "none",
            opentopography: "none",
            gacos: "none",
            cds: "keychain",
          },
        } as T;
      }
      if (command === "credential_clear_cds_key") {
        return {
          ok: true,
          removed: true,
          status: {
            ok: true,
            cdse: "none",
            usgs: "none",
            earthdata: "none",
            earthdata_input: {},
            bhoonidhi: "none",
            opentopography: "none",
            gacos: "none",
            cds: "none",
          },
        } as T;
      }
      throw new Error(`unexpected command: ${command}`);
    });

    const catalog = await weatherCatalogStatus({ probe_live: true });
    assert.equal(catalog.cds_credentials.source, "keychain");
    assert.equal(catalog.cds_credentials.configured, true);

    await weatherPlanAtmosphericQuery({
      bbox: [10, 20, 11, 21],
      acquisition_epochs_utc: ["2025-07-14T12:00:00Z"],
      variables: ["tcwv"],
      preferred_tier: "arco_era5",
    });
    await weatherFetchInSarSounding({
      bbox: [10, 20, 11, 21],
      acquisition_epochs_utc: ["2025-07-14T12:00:00Z"],
      variables: ["tcwv"],
    });
    await weatherCrosscheckGacosEra5({
      workspace_dir: "/ws",
      gacos_samples: [
        {
          epoch_utc: "2025-07-14T12:00:00Z",
          gacos_ztd_rel_path: "GACOS/20250714.ztd",
          gacos_rsc_rel_path: "GACOS/20250714.ztd.rsc",
          latitude: 20.5,
          longitude: 10.5,
        },
      ],
      era5_staged_rel_paths: ["weather/ERA5/ERA5_20250714_12.json"],
    });
    await weatherListStagedEra5({ workspace_dir: "/ws" });
    await weatherStageMintpyEra5({
      workspace_dir: "/ws",
      epoch_token_utc: "20250714_12",
      payload_format: "json",
      payload_json: { ok: true },
      provider_id: "arco_era5",
    });
    assert.equal(await credentialReadCdsStatus(), "rc_file");
    await credentialSaveCdsKey("synthetic-key-value");
    await credentialClearCdsKey();

    assert.deepEqual(
      calls.map((c) => c.command),
      [
        "weather_catalog_status",
        "weather_plan_atmospheric_query",
        "weather_fetch_insar_sounding",
        "weather_crosscheck_gacos_era5",
        "weather_list_staged_era5",
        "weather_stage_mintpy_era5",
        "credential_status",
        "credential_save_cds_key",
        "credential_clear_cds_key",
      ],
    );
    assert.deepEqual(calls[0].args, { request: { probe_live: true } });
    assert.ok(calls[1].args && "request" in calls[1].args);
    assert.ok(calls[2].args && "request" in calls[2].args);
    assert.ok(calls[3].args && "request" in calls[3].args);
    assert.ok(calls[4].args && "request" in calls[4].args);
    assert.deepEqual(calls[7].args, { apiKey: "synthetic-key-value" });
  });

  it("quietly falls back outside Tauri for status probes and never formats [object Object]", async () => {
    setWeatherInvokerForTest(null);
    const catalog = await weatherCatalogStatus();
    assert.equal(catalog.cds_credentials.source, "none");
    assert.equal(catalog.cds_credentials.configured, false);
    assert.equal(await credentialReadCdsStatus(), "none");

    const shellErr = {
      code: "WEATHER_BLOCKED_URL",
      message_key: "weather.error",
      context: "PRIVATE-TOKEN: secret-abc-123 refused 123456:12345678-1234-1234-1234-1234567890ab",
    };
    assert.equal(extractWeatherErrorCode(shellErr), "WEATHER_BLOCKED_URL");
    const formatted = formatWeatherError(shellErr, "fallback");
    assert.ok(formatted.includes("WEATHER_BLOCKED_URL"));
    assert.ok(!formatted.includes("secret-abc-123"));
    assert.ok(!formatted.includes("12345678-1234-1234-1234-1234567890ab"));
    assert.ok(!formatted.includes("[object Object]"));
    assert.equal(formatWeatherError({}, "fallback"), "fallback");
    assert.ok(!scrubWeatherSecretText("Authorization: Bearer my-tok").includes("my-tok"));
    assert.equal(WEATHER_CREDENTIALS_CHANGED_EVENT, "eostage:credentials-changed");
  });

  it("supports antimeridian WGS84 bboxes, rejects zero-span and invalid dates, and converts UTM zones", () => {
    assert.equal(isValidWgs84Bbox([179, 0, -179, 1]), true);
    assert.equal(isValidWgs84Bbox([180, 0, -180, 1]), false);
    assert.equal(isValidWgs84Bbox([0, 0, 20, 1]), false);
    assert.equal(isValidWgs84Bbox([10, 20, 11, 21, 99] as unknown as number[]), false);
    assert.equal(isValidWgs84Bbox([10, 20, 11, 21]), true);
    assert.equal(isValidWgs84Bbox([500000, 4000000, 510000, 4010000]), false);
    assert.equal(isValidWgs84Bbox([10, 25, 11, 20]), false);
    assert.equal(isValidWgs84Bbox([10, 20, 10, 21]), false);

    assert.equal(parseStrictUtcTimestamp("2025-07-14T13:21:42Z"), "2025-07-14T13:21:42Z");
    assert.equal(parseStrictUtcTimestamp("2025-07-14T13:21:42.900Z"), "2025-07-14T13:21:42.900Z");
    assert.equal(parseStrictUtcTimestamp("2025-07-14T13:21:42.000900Z"), null);
    assert.equal(parseStrictUtcTimestamp("2025-07-14T13:21:42.900123Z"), null);
    assert.equal(parseStrictUtcTimestamp("2025-07-14T15:21:42+02:00"), "2025-07-14T13:21:42Z");
    assert.equal(parseStrictUtcTimestamp("20250714T132142Z"), "2025-07-14T13:21:42Z");
    assert.equal(parseStrictUtcTimestamp("2025-02-31T12:00:00Z"), null);
    assert.equal(parseStrictUtcTimestamp("2025-04-31T00:00:00Z"), null);
    assert.equal(parseStrictUtcTimestamp("2025-13-01T00:00:00Z"), null);
    assert.equal(isEpochTimestampExact("20250714"), false);
    assert.equal(isEpochTimestampExact("2025-02-31T12:00:00Z"), false);

    assert.equal(extractCalendarYyyyMmDd("20250714"), "20250714");
    assert.equal(extractCalendarYyyyMmDd("2025-07-14"), "20250714");
    assert.equal(extractCalendarYyyyMmDd("2025-07-14T13:21:42Z"), "20250714");
    assert.equal(extractCalendarYyyyMmDd("2025-07-14T00:30:00+02:00"), "20250713");
    assert.equal(extractCalendarYyyyMmDd("2025-02-30"), null);

    // Non-physical huge eastings MUST return null immediately (zero infinite loop!).
    assert.equal(utmBoundsToWgs84Bbox([1e10, 2147000, 1e10 + 1000, 2150000], 32614), null);
    assert.equal(utmBoundsToWgs84Bbox([1e100, 2147000, 1e100 + 1000, 2150000], 32614), null);

    // UTM Zone 14N around Mexico City (lon ~ -99.1332, lat ~ 19.4326 -> E ~ 486016, N ~ 2148697)
    const mxBbox = utmBoundsToWgs84Bbox([485000, 2147000, 487000, 2150000], 32614);
    assert.ok(mxBbox);
    const mxCenterLon = (mxBbox[0] + mxBbox[2]) / 2;
    const mxCenterLat = (mxBbox[1] + mxBbox[3]) / 2;
    assert.ok(Math.abs(mxCenterLon - -99.133) < 0.01, `mxLon=${mxCenterLon}`);
    assert.ok(Math.abs(mxCenterLat - 19.431) < 0.01, `mxLat=${mxCenterLat}`);

    // UTM Zone 45N around Dingri, Tibet (lon ~ 86.625, lat ~ 28.60 -> E ~ 463344, N ~ 3163700)
    const dgBbox = utmBoundsToWgs84Bbox([462344, 3162700, 464344, 3164700], 32645);
    assert.ok(dgBbox);
    assert.ok(Math.abs((dgBbox[0] + dgBbox[2]) / 2 - 86.625) < 0.01);
    assert.ok(Math.abs((dgBbox[1] + dgBbox[3]) / 2 - 28.6) < 0.01);
    assert.equal(utmBoundsToWgs84Bbox([0, 0, 1000, 1000], 3857), null);
  });

  it("extracts granule UTC timestamps from basenames only, brackets sub-hour epochs, and rejects date-only SAR", () => {
    const granuleMap = extractGranuleUtcTimestamps([
      { display_name: "S1A_IW_SLC__1SDV_20250714T132142_20250714T132209_059999.zip" },
      // Parent dir contains decoy 00:00:00 -> MUST extract basename 13:05:00Z!
      { product_file_path: "/data/20250726T000000/NISAR_L2_PR_GUNW_20250726T130500_20250726T130530.h5" },
      // Exact multi-epoch NISAR GUNW basename from ifg_manifest.rs -> BOTH primary & secondary!
      {
        display_name:
          "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001.h5",
        date1: "20261206",
        date2: "20261218",
      },
      // Same-day cross-item conflict -> excluded
      { display_name: "S1A_20250801T060000.zip" },
      { display_name: "S1B_20250801T180000.zip" },
    ]);
    assert.equal(granuleMap["20250714"], "2025-07-14T13:21:42Z");
    assert.equal(granuleMap["20250726"], "2025-07-26T13:05:00Z");
    assert.equal(granuleMap["20261206"], "2026-12-06T22:57:43Z");
    assert.equal(granuleMap["20261218"], "2026-12-18T22:57:43Z");
    assert.equal(granuleMap["20250801"], undefined);

    assert.deepEqual(resolveGacosRelDirFromCfg("mintpy.troposphericDelay.gacosDir = ../GACOS\n", "mintpy"), {
      ok: true,
      relDir: "GACOS",
    });
    assert.deepEqual(resolveGacosRelDirFromCfg("mintpy.troposphericDelay.gacosDir = ../../outside", "mintpy"), {
      ok: false,
      reason: "outside_workspace",
    });
    assert.deepEqual(resolveGacosRelDirFromCfg("mintpy.troposphericDelay.gacosDir = /abs/gacos", "mintpy"), {
      ok: false,
      reason: "outside_workspace",
    });

    const f13 = parseStagedEra5Json(
      JSON.stringify({ epoch_utc: "2025-07-14T13:00:00Z", provider_id: "arco_era5", ztd_mm: 2400.0, zwd_mm: 115.2 }),
      "weather/ERA5/ERA5_20250714_13.json",
    );
    const f14 = parseStagedEra5Json(
      JSON.stringify({ epoch_utc: "2025-07-14T14:00:00Z", provider_id: "arco_era5", ztd_mm: 2436.0, zwd_mm: 120.0 }),
      "weather/ERA5/ERA5_20250714_14.json",
    );
    assert.ok(f13 && f14);
    assert.equal(parseStagedEra5Json(JSON.stringify({ epoch_utc: "2025-07-14T13:00:00Z", ztd_mm: -10 }), "weather/ERA5/bad.json"), null);

    // Date-only SAR epoch MUST be rejected (never substitute ERA5 hour).
    assert.deepEqual(
      buildGacosCrosscheckPayload({
        workspaceDir: "/ws",
        gacosRelDir: "GACOS",
        rawDates: ["20250714"],
        stagedFiles: [f13, f14],
        sampleLat: 19.43,
        sampleLon: -99.13,
      }),
      { ok: false, reason: "date_only_epochs" },
    );

    // Sub-hour exact SAR UTC timestamp brackets [13:00Z, 14:00Z] cleanly!
    const built = buildGacosCrosscheckPayload({
      workspaceDir: "/ws",
      gacosRelDir: "GACOS",
      rawDates: ["2025-07-14T13:21:42Z"],
      stagedFiles: [f13, f14],
      sampleLat: 19.43,
      sampleLon: -99.13,
    });
    assert.equal(built.ok, true);
    if (built.ok) {
      assert.equal(built.matchedCount, 1);
      assert.equal(built.totalCount, 1);
      assert.equal(built.request.total_stack_epochs, 1);
      assert.deepEqual(built.request.era5_staged_rel_paths, [
        "weather/ERA5/ERA5_20250714_13.json",
        "weather/ERA5/ERA5_20250714_14.json",
      ]);
      assert.equal(built.request.gacos_samples[0].latitude, 19.43);
      assert.equal(built.request.gacos_samples[0].longitude, -99.13);
    }
    assert.deepEqual(
      buildGacosCrosscheckPayload({
        workspaceDir: "/ws",
        gacosRelDir: "GACOS",
        rawDates: ["2025-07-14T13:21:42Z"],
        stagedFiles: [f13, f14],
        sampleLat: null,
        sampleLon: null,
      }),
      { ok: false, reason: "no_sampling_point" },
    );

    // Deduplicates rawDates for totalCount / total_stack_epochs, and excludes ambiguous
    // same-day multi-epoch collisions on daily GACOS YYYYMMDD.ztd files.
    const f15: ParsedStagedEra5File = {
      relPath: "weather/ERA5/ERA5_20250714_15.json",
      epochUtc: "2025-07-14T15:00:00Z",
      dateKey: "20250714",
      providerId: "arco_era5",
      ztdMm: 2440,
      zwdMm: 145,
      zhdMm: 2295,
      losDelayEstMm: null,
    };
    const f26: ParsedStagedEra5File = {
      relPath: "weather/ERA5/ERA5_20250726_13.json",
      epochUtc: "2025-07-26T13:00:00Z",
      dateKey: "20250726",
      providerId: "arco_era5",
      ztdMm: 2410,
      zwdMm: 115,
      zhdMm: 2295,
      losDelayEstMm: null,
    };
    const dedup = buildGacosCrosscheckPayload({
      workspaceDir: "/ws",
      gacosRelDir: "GACOS",
      rawDates: [
        "2025-07-14T13:00:00Z",
        "2025-07-14T15:00:00Z",
        "2025-07-26T13:00:00Z",
        "2025-07-26T13:00:00Z",
      ],
      stagedFiles: [f13, f15, f26],
      sampleLat: 19.43,
      sampleLon: -99.13,
    });
    assert.equal(dedup.ok, true);
    if (dedup.ok) {
      assert.equal(dedup.totalCount, 3);
      assert.equal(dedup.ambiguousDayCount, 1);
      assert.equal(dedup.matchedCount, 1);
      assert.equal(dedup.request.total_stack_epochs, 3);
      assert.deepEqual(
        dedup.request.gacos_samples.map((s) => s.epoch_utc),
        ["2025-07-26T13:00:00Z"],
      );
    }

    // Cross-alias conflict on same calendar day rejects ambiguous day instead of picking earliest.
    const crossAlias = extractGranuleUtcTimestamps([
      {
        display_name: "S1A_IW_SLC__1SDV_20250714T060000_20250714T060030.SAFE",
        product_file_path: "/ws/S1A_IW_SLC__1SDV_20250714T180000_20250714T180030.SAFE",
      },
    ]);
    assert.deepEqual(crossAlias, {});

    // resolveGacosRelDirFromCfg aligns with MintPy/Rust rules:
    // non-empty cfg without gacosDir / auto -> mintpy/GACOS, rejects ~, keeps quotes literal.
    assert.deepEqual(resolveGacosRelDirFromCfg("mintpy.troposphericDelay.method = gacos\n"), {
      ok: true,
      relDir: "mintpy/GACOS",
    });
    assert.deepEqual(resolveGacosRelDirFromCfg("mintpy.troposphericDelay.gacosDir = auto\n"), {
      ok: true,
      relDir: "mintpy/GACOS",
    });
    assert.deepEqual(resolveGacosRelDirFromCfg("mintpy.troposphericDelay.gacosDir = ~/outside\n"), {
      ok: false,
      reason: "outside_workspace",
    });
    assert.deepEqual(
      resolveGacosRelDirFromCfg('mintpy.troposphericDelay.gacosDir = "../GACOS"\n'),
      { ok: true, relDir: 'mintpy/"../GACOS"' },
    );
    // Absent cfg -> GACOS; present empty cfg -> mintpy/GACOS; case-sensitive key match; reject backslash.
    assert.deepEqual(resolveGacosRelDirFromCfg(null), { ok: true, relDir: "GACOS" });
    assert.deepEqual(resolveGacosRelDirFromCfg(undefined), { ok: true, relDir: "GACOS" });
    assert.deepEqual(resolveGacosRelDirFromCfg(""), { ok: true, relDir: "mintpy/GACOS" });
    assert.deepEqual(resolveGacosRelDirFromCfg("mintpy.troposphericdelay.gacosDir = ../OTHER\n"), {
      ok: true,
      relDir: "mintpy/GACOS",
    });
    assert.deepEqual(resolveGacosRelDirFromCfg("mintpy.troposphericDelay.gacosDir = a\\b\n"), {
      ok: false,
      reason: "outside_workspace",
    });
    assert.deepEqual(
      buildGacosCrosscheckPayload({
        workspaceDir: "/ws",
        gacosRelDir: "a\\b",
        rawDates: ["2025-07-14T13:00:00Z"],
        stagedFiles: [f13],
        sampleLat: 19.43,
        sampleLon: -99.13,
      }),
      { ok: false, reason: "invalid_gacos_dir" },
    );
    // Mixed date-only + exact-UTC on same calendar day MUST be treated as ambiguous.
    assert.deepEqual(
      buildGacosCrosscheckPayload({
        workspaceDir: "/ws",
        gacosRelDir: "GACOS",
        rawDates: ["20250714", "2025-07-14T13:00:00Z", "2025-07-14T13:00:00Z"],
        stagedFiles: [f13],
        sampleLat: 19.43,
        sampleLon: -99.13,
      }),
      { ok: false, reason: "ambiguous_days", ambiguousDayCount: 1 },
    );
    // Preserve valid POSIX whitespace inside gacosRelDir verbatim (strip ONLY trailing '/').
    const spaced = buildGacosCrosscheckPayload({
      workspaceDir: "/ws",
      gacosRelDir: "mintpy/folder ",
      rawDates: ["2025-07-14T13:00:00Z"],
      stagedFiles: [f13],
      sampleLat: 19.43,
      sampleLon: -99.13,
    });
    assert.equal(spaced.ok, true);
    if (spaced.ok) {
      assert.equal(
        spaced.request.gacos_samples[0].gacos_ztd_rel_path,
        "mintpy/folder /20250714.ztd",
      );
      assert.equal(
        spaced.request.gacos_samples[0].gacos_rsc_rel_path,
        "mintpy/folder /20250714.ztd.rsc",
      );
    }
    assert.deepEqual(
      buildGacosCrosscheckPayload({
        workspaceDir: "/ws",
        gacosRelDir: "   ",
        rawDates: ["2025-07-14T13:00:00Z"],
        stagedFiles: [f13],
        sampleLat: 19.43,
        sampleLon: -99.13,
      }),
      { ok: false, reason: "invalid_gacos_dir" },
    );
    assert.deepEqual(
      buildGacosCrosscheckPayload({
        workspaceDir: "/ws",
        gacosRelDir: "mintpy/bad\ndir",
        rawDates: ["2025-07-14T13:00:00Z"],
        stagedFiles: [f13],
        sampleLat: 19.43,
        sampleLon: -99.13,
      }),
      { ok: false, reason: "invalid_gacos_dir" },
    );
  });

  it("serializes CDS save and clear mutations through a FIFO queue with zero unhandledRejection on failure", async () => {
    const order: string[] = [];
    const unhandled: unknown[] = [];
    const onUnhandled = (reason: unknown) => {
      unhandled.push(reason);
    };
    process.on("unhandledRejection", onUnhandled);
    try {
      let rejectSave: ((err: Error) => void) | null = null;
      setWeatherInvokerForTest(async <T,>(command: string) => {
        order.push(`start:${command}`);
        if (command === "credential_save_cds_key") {
          await new Promise<void>((_, reject) => {
            rejectSave = reject;
          });
        }
        order.push("end:credential_clear_cds_key");
        return {
          ok: true,
          removed: true,
          status: { ok: true, cdse: "none", usgs: "none", earthdata: "none", earthdata_input: {}, bhoonidhi: "none", opentopography: "none", gacos: "none", cds: "none" },
        } as T;
      });

      const pSave = credentialSaveCdsKey("synthetic-fifo-key");
      const pClear = credentialClearCdsKey();
      await new Promise((r) => setTimeout(r, 15));
      assert.deepEqual(order, ["start:credential_save_cds_key"]);
      rejectSave?.(new Error("CREDENTIAL_STORE_UNAVAILABLE"));
      await assert.rejects(() => pSave, /CREDENTIAL_STORE_UNAVAILABLE/);
      await pClear;
      await new Promise((r) => setTimeout(r, 15));
      assert.deepEqual(order, [
        "start:credential_save_cds_key",
        "start:credential_clear_cds_key",
        "end:credential_clear_cds_key",
      ]);
      assert.equal(unhandled.length, 0, `unexpected unhandledRejection: ${String(unhandled[0])}`);
    } finally {
      process.off("unhandledRejection", onUnhandled);
    }
  });
});
