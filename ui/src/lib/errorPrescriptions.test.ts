import assert from "node:assert/strict";
import test from "node:test";
import {
  inferErrorCodeFromText,
  listAllErrorPrescriptions,
  lookupErrorPrescription,
  resolveErrorPrescription,
} from "./errorPrescriptions.ts";

test("errorPrescriptions loads embedded v1 registry and looks up canonical codes", () => {
  const all = listAllErrorPrescriptions();
  assert.ok(all.length >= 48, `expected >= 48 prescriptions, got ${all.length}`);

  const dl002 = lookupErrorPrescription("DL002");
  assert.ok(dl002);
  assert.equal(dl002.error_class, "integrity");
  assert.equal(dl002.retryable, true);
  assert.equal(dl002.action_route, "clean_redownload");

  const cds = lookupErrorPrescription("  cds_licence_not_accepted ");
  assert.ok(cds);
  assert.equal(cds.code, "CDS_LICENCE_NOT_ACCEPTED");
  assert.equal(cds.error_class, "auth");
  assert.equal(cds.retryable, false);
  assert.equal(cds.action_route, "settings_credentials");

  for (const code of [
    "CDSE_ODATA_HTTP_SERVER",
    "CDSE_OAUTH_TRANSPORT_FAILED",
    "USGS_M2M_RATE_LIMITED",
    "USGS_M2M_TIMEOUT",
    "USGS_M2M_TRANSPORT_FAILED",
  ]) {
    const entry = lookupErrorPrescription(code);
    assert.ok(entry, `missing prescription for ${code}`);
    assert.equal(entry.retryable, true);
  }

  assert.equal(lookupErrorPrescription("UNKNOWN_ERROR_CODE_XYZ"), null);
  assert.equal(lookupErrorPrescription(""), null);
});

test("errorPrescriptions infers codes from structured objects and CDS 403 licence messages", () => {
  assert.equal(
    inferErrorCodeFromText("USGS_M2M_TIMEOUT: upstream timed out after 30s"),
    "USGS_M2M_TIMEOUT",
  );
  assert.equal(
    inferErrorCodeFromText(
      "HTTP 403 from cds.climate.copernicus.eu: required licences not accepted",
    ),
    "CDS_LICENCE_NOT_ACCEPTED",
  );

  const fromObj = resolveErrorPrescription({
    code: "AGENT_SERVICE_REFUSED",
    detail: "CDSE_ODATA_HTTP_SERVER: 503 Service Unavailable",
  });
  assert.ok(fromObj);
  assert.equal(fromObj.code, "CDSE_ODATA_HTTP_SERVER");
  assert.equal(fromObj.action_route, "retry_task");

  const fromErr = resolveErrorPrescription(new Error("DL004: invalid bearer token"));
  assert.ok(fromErr);
  assert.equal(fromErr.code, "DL004");
  assert.equal(fromErr.retryable, false);

  assert.equal(resolveErrorPrescription("everything succeeded normally"), null);
});
