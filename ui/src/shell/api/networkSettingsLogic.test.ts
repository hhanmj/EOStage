import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_GLOBAL_PROXY_MODE,
  KNOWN_NETWORK_SOURCES,
  assembleManualProxyUrl,
  getDefaultNetworkProxySettings,
  normalizeSourceOverrides,
  parseManualProxyFields,
  resolveEffectiveChannelMode,
  projectProxyMode,
  proxyFieldsForMode,
  validateProxyUrl,
  PROBE_ERROR_REASONS,
  TEST_ENDPOINTS,
} from "./networkSettingsLogic.ts";

test("proxy mode projection round-trips both global_mode and legacy two-field state", () => {
  assert.equal(DEFAULT_GLOBAL_PROXY_MODE, "direct");
  assert.equal(
    projectProxyMode({ proxy_enabled: false, proxy_url: "http://127.0.0.1:7897", global_mode: "direct" }),
    "direct",
  );
  assert.equal(
    projectProxyMode({ proxy_enabled: true, proxy_url: "http://127.0.0.1:7897", global_mode: "system" }),
    "system",
  );
  assert.equal(
    projectProxyMode({ proxy_enabled: true, proxy_url: "http://127.0.0.1:7897", global_mode: "manual" }),
    "manual",
  );
  // direct: disabled proxy
  assert.equal(
    projectProxyMode({ proxy_enabled: false, proxy_url: "" }),
    "direct",
  );
  assert.equal(
    projectProxyMode({ proxy_enabled: false, proxy_url: "http://127.0.0.1:7890" }),
    "direct",
  );
  // system: enabled with an empty URL (the saved form of 自动识别系统代理)
  assert.equal(
    projectProxyMode({ proxy_enabled: true, proxy_url: "" }),
    "system",
  );
  assert.equal(
    projectProxyMode({ proxy_enabled: true, proxy_url: "   " }),
    "system",
  );
  // manual: enabled with a URL
  assert.equal(
    projectProxyMode({ proxy_enabled: true, proxy_url: "http://127.0.0.1:7890" }),
    "manual",
  );
});

test("saving the system mode persists an enabled proxy with an empty url", () => {
  // This is exactly the payload whose empty proxy_url the backend used to
  // reject with a URL parse error, silently losing the Owner's selection.
  assert.deepEqual(
    proxyFieldsForMode("system", { host: "127.0.0.1", port: "7890" }),
    { proxy_enabled: true, proxy_url: "" },
  );
  assert.deepEqual(
    proxyFieldsForMode("direct", { host: "127.0.0.1", port: "7890" }),
    { proxy_enabled: false, proxy_url: "" },
  );
  assert.deepEqual(
    proxyFieldsForMode("manual", { host: "127.0.0.1", port: "7890" }),
    { proxy_enabled: true, proxy_url: "http://127.0.0.1:7890" },
  );
  for (const mode of ["direct", "system", "manual"] as const) {
    const fields = proxyFieldsForMode(mode, {
      host: "127.0.0.1",
      port: "7890",
    });
    assert.equal(projectProxyMode(fields), mode);
  }
});

test("per-channel defaults route only GEE and Bhoonidhi through proxy while all others stay direct (9/9 parity)", () => {
  assert.deepEqual(
    KNOWN_NETWORK_SOURCES.map((s) => s.id),
    [
      "gee",
      "bhoonidhi",
      "earthdata",
      "cdse",
      "usgs_m2m",
      "dem",
      "gacos",
      "mpc",
      "comet_licsar",
    ],
  );
  assert.equal(KNOWN_NETWORK_SOURCES.length, TEST_ENDPOINTS.length);
  assert.deepEqual(
    KNOWN_NETWORK_SOURCES.map((s) => s.probeId).sort(),
    TEST_ENDPOINTS.map((ep) => ep.id).sort(),
  );
  const defaults = getDefaultNetworkProxySettings();
  assert.equal(defaults.global_mode, "direct");
  for (const src of KNOWN_NETWORK_SOURCES) {
    assert.equal((src as { badge_zh?: string }).badge_zh, undefined);
    const eff = resolveEffectiveChannelMode(
      defaults.global_mode,
      defaults.source_overrides[src.id]!,
    );
    if (src.id === "gee" || src.id === "bhoonidhi") {
      assert.equal(eff, "system");
    } else {
      assert.equal(eff, "direct");
    }
  }
  const normalized = normalizeSourceOverrides({
    gee: "manual",
    comet_licsar: "manual",
    unknown_key: "manual",
  } as Record<string, string>);
  assert.equal(normalized.gee, "manual");
  assert.equal(normalized.comet_licsar, "manual");
  assert.equal(normalized.bhoonidhi, "system");
  assert.equal(normalized.earthdata, "follow_global");
  assert.equal(resolveEffectiveChannelMode("direct", normalized.gee), "manual");
  assert.equal(resolveEffectiveChannelMode("direct", normalized.comet_licsar), "manual");
  assert.equal(resolveEffectiveChannelMode("direct", normalized.earthdata), "direct");
});

test("probe endpoint list covers every provider with valid site links", () => {
  assert.deepEqual(
    TEST_ENDPOINTS.map((ep) => ep.id),
    [
      "cdse",
      "earthdata",
      "bhoonidhi",
      "usgs_m2m",
      "mpc",
      "opentopography",
      "gee",
      "gacos",
      "comet_licsar",
    ],
  );
  for (const ep of TEST_ENDPOINTS) {
    assert.ok(ep.name, `${ep.id} has a display name`);
    if (ep.id === "gacos") {
      assert.equal(ep.site, "http://www.gacos.net/");
    } else {
      assert.ok(ep.site.startsWith("https://"), `${ep.id} site must be https`);
    }
  }
});

test("every non-green probe error code has a hover reason", () => {
  for (const code of [
    "timeout",
    "tls_error",
    "transport_unavailable",
    "proxy_configuration_rejected",
    "probe_deadline_exceeded",
  ]) {
    assert.ok(PROBE_ERROR_REASONS[code], `${code} needs a reason`);
  }
});

test("matches backend proxy URL rules identically across hosts, trailing slash, default ports, IPv6, and socks5", () => {
  const parsedHttps = parseManualProxyFields("https://proxy.example:443/");
  assert.equal(parsedHttps.scheme, "https");
  assert.equal(parsedHttps.host, "proxy.example");
  assert.equal(parsedHttps.port, "443");
  assert.equal(
    assembleManualProxyUrl(parsedHttps.host, "8443", parsedHttps.scheme),
    "https://proxy.example:8443",
  );
  assert.equal(
    assembleManualProxyUrl("127.0.0.1", "7897"),
    "http://127.0.0.1:7897",
  );

  // Accepted + canonical normalization
  assert.deepEqual(validateProxyUrl("https://proxy.example:443"), {
    ok: true,
    normalizedUrl: "https://proxy.example:443",
  });
  assert.deepEqual(validateProxyUrl("http://proxy.example:80/"), {
    ok: true,
    normalizedUrl: "http://proxy.example:80",
  });
  assert.deepEqual(validateProxyUrl("https://[::1]:443/"), {
    ok: true,
    normalizedUrl: "https://[::1]:443",
  });
  assert.deepEqual(validateProxyUrl("http://127.0.0.1:7890"), {
    ok: true,
    normalizedUrl: "http://127.0.0.1:7890",
  });

  // Rejected identically to backend ManualProxy::from_url
  assert.equal(validateProxyUrl("http://my_proxy:7890").ok, false);
  assert.equal(validateProxyUrl("http://proxy.example:80/foo").ok, false);
  assert.equal(validateProxyUrl("http://proxy.example:80//").ok, false);
  assert.equal(validateProxyUrl("http://proxy.example:80?x=1").ok, false);
  const socks5Result = validateProxyUrl("socks5://127.0.0.1:1080");
  assert.equal(socks5Result.ok, false);
  assert.equal(socks5Result.error_zh, "仅支持 http:// 或 https:// 代理协议");
  assert.equal(validateProxyUrl("socks5h://127.0.0.1:1080").ok, false);
  assert.equal(validateProxyUrl("http://127.0.0.1:0").ok, false);
  assert.equal(validateProxyUrl("https://127.0.0.1:0").ok, false);
  assert.equal(validateProxyUrl("https://proxy.example").ok, false);
});
