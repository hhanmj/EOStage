import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import {
  CDS_API_KEYRING_SERVICE,
  MAX_CDS_KEY_UTF16_UNITS,
  WEATHER_CREDENTIALS_CHANGED_EVENT,
  credentialClearCdsKey,
  credentialReadCdsStatus,
  credentialSaveCdsKey,
  extractWeatherErrorCode,
  formatWeatherError,
  isEpochTimestampExact,
  isValidWgs84Bbox,
  scrubWeatherSecretText,
  setWeatherInvokerForTest,
  validateCdsApiKey,
  weatherCatalogStatus,
  weatherCrosscheckGacosEra5,
  weatherFetchInSarSounding,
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
    assert.deepEqual(calls[6].args, { apiKey: "synthetic-key-value" });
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

  it("supports antimeridian WGS84 bboxes, rejects projected meters, and distinguishes exact UTC timestamps", () => {
    assert.equal(isValidWgs84Bbox([170, -10, -170, 10]), true);
    assert.equal(isValidWgs84Bbox([10, 20, 11, 21]), true);
    assert.equal(isValidWgs84Bbox([500000, 4000000, 510000, 4010000]), false);
    assert.equal(isValidWgs84Bbox([10, 25, 11, 20]), false);
    assert.equal(isValidWgs84Bbox([10, 20, 10, 21]), false);

    assert.equal(isEpochTimestampExact("2025-07-14T13:21:42Z"), true);
    assert.equal(isEpochTimestampExact("20250714T132142Z"), true);
    assert.equal(isEpochTimestampExact("20250714"), false);
    assert.equal(isEpochTimestampExact("2025-07-14"), false);
  });

  it("serializes CDS save and clear mutations through a module-level FIFO queue", async () => {
    const order: string[] = [];
    let releaseSave: (() => void) | null = null;
    setWeatherInvokerForTest(async <T,>(command: string) => {
      order.push(`start:${command}`);
      if (command === "credential_save_cds_key") {
        await new Promise<void>((resolve) => {
          releaseSave = resolve;
        });
        order.push("end:credential_save_cds_key");
        return {
          ok: true,
          removed: false,
          status: { ok: true, cdse: "none", usgs: "none", earthdata: "none", earthdata_input: {}, bhoonidhi: "none", opentopography: "none", gacos: "none", cds: "keychain" },
        } as T;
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
    releaseSave?.();
    await Promise.all([pSave, pClear]);
    assert.deepEqual(order, [
      "start:credential_save_cds_key",
      "end:credential_save_cds_key",
      "start:credential_clear_cds_key",
      "end:credential_clear_cds_key",
    ]);
  });
});
