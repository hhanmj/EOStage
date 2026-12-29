import assert from "node:assert/strict";
import test from "node:test";
import { errors as enErrors } from "../../i18n/locales/en/errors.ts";
import { errors as jaErrors } from "../../i18n/locales/ja/errors.ts";
import { errors as zhCnErrors } from "../../i18n/locales/zh-CN/errors.ts";
import {
  DEFAULT_GLOBAL_PROXY_MODE,
  KNOWN_NETWORK_SOURCES,
  applyNetworkScenePreset,
  assembleManualProxyUrl,
  detectActiveNetworkScenePreset,
  getDefaultNetworkProxySettings,
  isNetworkTransportFailure,
  normalizeSourceOverrides,
  parseManualProxyFields,
  resolveEffectiveChannelMode,
  resolveNetworkChannelForContext,
  shouldOfferSwitchToSystemProxyRetry,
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

test("per-channel Smart Split defaults route GEE, Bhoonidhi, PublicData, and COMET-LiCSAR through proxy while 6 direct-friendly channels stay direct (10/10 parity)", () => {
  assert.deepEqual(
    KNOWN_NETWORK_SOURCES.map((s) => s.id),
    [
      "gee",
      "bhoonidhi",
      "public_data",
      "earthdata",
      "cdse",
      "usgs_m2m",
      "dem",
      "gacos",
      "mpc",
      "comet_licsar",
    ],
  );
  assert.equal(KNOWN_NETWORK_SOURCES.length, 10);
  assert.equal(KNOWN_NETWORK_SOURCES.length, TEST_ENDPOINTS.length);
  assert.deepEqual(
    KNOWN_NETWORK_SOURCES.map((s) => s.probeId).sort(),
    TEST_ENDPOINTS.map((ep) => ep.id).sort(),
  );
  const defaults = getDefaultNetworkProxySettings();
  assert.equal(defaults.global_mode, "direct");
  assert.equal(
    detectActiveNetworkScenePreset(defaults.global_mode, defaults.source_overrides),
    "smart_split",
  );
  for (const src of KNOWN_NETWORK_SOURCES) {
    assert.equal((src as { badge_zh?: string }).badge_zh, undefined);
    const eff = resolveEffectiveChannelMode(
      defaults.global_mode,
      defaults.source_overrides[src.id]!,
    );
    if (
      src.id === "gee" ||
      src.id === "bhoonidhi" ||
      src.id === "public_data" ||
      src.id === "comet_licsar"
    ) {
      assert.equal(eff, "system");
    } else {
      assert.equal(eff, "direct");
    }
  }
  const normalized = normalizeSourceOverrides({
    gee: "manual",
    bhoonidhi: "direct",
    comet_licsar: "manual",
    unknown_key: "manual",
  } as Record<string, string>);
  assert.equal(normalized.gee, "manual");
  assert.equal(normalized.bhoonidhi, "direct");
  assert.equal(normalized.comet_licsar, "manual");
  assert.equal(normalized.public_data, "system");
  assert.equal(normalized.earthdata, "follow_global");
  assert.equal(resolveEffectiveChannelMode("direct", normalized.gee), "manual");
  assert.equal(resolveEffectiveChannelMode("direct", normalized.bhoonidhi), "direct");
  assert.equal(resolveEffectiveChannelMode("direct", normalized.public_data), "system");
  assert.equal(resolveEffectiveChannelMode("direct", normalized.earthdata), "direct");
});

test("fresh clean profile defaults comet_licsar to system proxy with smart_split preset active", () => {
  const defaults = getDefaultNetworkProxySettings();
  assert.equal(defaults.global_mode, "direct");
  assert.equal(defaults.source_overrides.comet_licsar, "system");
  assert.equal(
    resolveEffectiveChannelMode(defaults.global_mode, defaults.source_overrides.comet_licsar),
    "system",
  );
  assert.equal(
    detectActiveNetworkScenePreset(defaults.global_mode, defaults.source_overrides),
    "smart_split",
  );

  const normalizedEmpty = normalizeSourceOverrides(undefined);
  assert.equal(normalizedEmpty.comet_licsar, "system");
  assert.equal(detectActiveNetworkScenePreset("direct", normalizedEmpty), "smart_split");
});

test("three one-click network scene presets apply and detect cleanly", () => {
  const smart = applyNetworkScenePreset("smart_split");
  assert.equal(detectActiveNetworkScenePreset(smart.global_mode, smart.source_overrides), "smart_split");
  assert.equal(resolveEffectiveChannelMode(smart.global_mode, smart.source_overrides.gee), "system");
  assert.equal(resolveEffectiveChannelMode(smart.global_mode, smart.source_overrides.public_data), "system");
  assert.equal(resolveEffectiveChannelMode(smart.global_mode, smart.source_overrides.cdse), "direct");

  const allSys = applyNetworkScenePreset("all_system");
  assert.equal(detectActiveNetworkScenePreset(allSys.global_mode, allSys.source_overrides), "all_system");
  for (const src of KNOWN_NETWORK_SOURCES) {
    assert.equal(resolveEffectiveChannelMode(allSys.global_mode, allSys.source_overrides[src.id]), "system");
  }

  const allDir = applyNetworkScenePreset("all_direct");
  assert.equal(detectActiveNetworkScenePreset(allDir.global_mode, allDir.source_overrides), "all_direct");
  for (const src of KNOWN_NETWORK_SOURCES) {
    assert.equal(resolveEffectiveChannelMode(allDir.global_mode, allDir.source_overrides[src.id]), "direct");
  }

  const custom = { ...smart.source_overrides, cdse: "system" as const };
  assert.equal(detectActiveNetworkScenePreset("direct", custom), null);
});

test("GEM-15 routes to gee, FABDEM & Active Faults route to public_data, and transport error guidance ignores auth/disk failures", () => {
  assert.equal(
    resolveNetworkChannelForContext({ resourceId: "dem.gem15-dtm.v1", providerId: "dem" }),
    "gee",
  );
  assert.equal(
    resolveNetworkChannelForContext({ demSource: "GEM15_PUBLIC", providerId: "DEM" }),
    "gee",
  );
  assert.equal(
    resolveNetworkChannelForContext({ errorText: "GET storage.googleapis.com timed out" }),
    "gee",
  );
  assert.equal(
    resolveNetworkChannelForContext({ resourceId: "dem.fabdem.v1", providerId: "dem" }),
    "public_data",
  );
  assert.equal(
    resolveNetworkChannelForContext({ resourceId: "geodesy.gem.active-faults.v1" }),
    "public_data",
  );
  assert.equal(
    resolveNetworkChannelForContext({ errorText: "TLS error connecting to cdn-lfs-us-1.huggingface.co" }),
    "public_data",
  );
  assert.equal(
    resolveNetworkChannelForContext({ errorText: "connection reset on raw.githubusercontent.com" }),
    "public_data",
  );
  assert.equal(
    resolveNetworkChannelForContext({ resourceId: "science.sentinel-2.l2a.v1" }),
    "cdse",
  );

  assert.equal(isNetworkTransportFailure({ message: "failed to lookup address information: nodename nor servname" }), true);
  assert.equal(isNetworkTransportFailure({ message: "tcp connect error: Connection reset by peer" }), true);
  assert.equal(isNetworkTransportFailure({ message: "TLS handshake failed: unexpected EOF" }), true);
  assert.equal(isNetworkTransportFailure({ codes: ["DL005"], message: "连接超时" }), true);
  assert.equal(isNetworkTransportFailure({ codes: ["DL005"], message: "未找到该场景当前可用的官方下载地址" }), false);
  assert.equal(isNetworkTransportFailure({ codes: ["DL005"], message: "当前产品类型不支持实时下载解析" }), false);
  assert.equal(isNetworkTransportFailure({ codes: ["DL005"], message: "CMR 返回的下载元数据无效" }), false);
  assert.equal(isNetworkTransportFailure({ codes: ["DL005"], message: "redirect host not in allowlist" }), false);

  assert.equal(isNetworkTransportFailure({ codes: ["DL004"], message: "HTTP 401 Unauthorized" }), false);
  assert.equal(isNetworkTransportFailure({ codes: ["DL003"], message: "磁盘空间不足" }), false);
  assert.equal(isNetworkTransportFailure({ codes: ["CDSE_AUTH_FAILED"], message: "登录凭据无效" }), false);

  const defaults = getDefaultNetworkProxySettings();
  assert.equal(
    shouldOfferSwitchToSystemProxyRetry({
      globalMode: defaults.global_mode,
      sourceOverrides: defaults.source_overrides,
      channelId: "cdse",
      message: "Connection timed out",
    }),
    true,
  );
  assert.equal(
    shouldOfferSwitchToSystemProxyRetry({
      globalMode: defaults.global_mode,
      sourceOverrides: defaults.source_overrides,
      channelId: "public_data",
      message: "Connection timed out",
    }),
    false,
  );
  assert.equal(
    isNetworkTransportFailure({ codes: ["LICSAR_JASMIN_UNAVAILABLE"] }),
    true,
  );
  assert.equal(
    shouldOfferSwitchToSystemProxyRetry({
      globalMode: defaults.global_mode,
      sourceOverrides: { ...defaults.source_overrides, comet_licsar: "direct" },
      channelId: "comet_licsar",
      codes: ["LICSAR_JASMIN_UNAVAILABLE"],
    }),
    true,
  );
  // Regression for Bug #1: COMET-LiCSAR must map to comet_licsar even when stale demSource="COP30" is present,
  // and must NOT offer "switch to system proxy" when comet_licsar is already set to "system".
  assert.equal(
    resolveNetworkChannelForContext({
      resourceId: "science.comet.licsar.v1",
      demSource: "COP30",
      errorText: "无法连接 COMET-LiCSAR (JASMIN) 上游目录服务。请检查设置中 COMET-LiCSAR 通道的系统代理或手动代理配置后重试。",
    }),
    "comet_licsar",
  );
  assert.equal(
    shouldOfferSwitchToSystemProxyRetry({
      globalMode: defaults.global_mode,
      sourceOverrides: defaults.source_overrides,
      channelId: "comet_licsar",
      codes: ["LICSAR_JASMIN_UNAVAILABLE"],
    }),
    false,
  );
});

test("P1-1: localized zh-CN, en, and ja LICSAR & openGeodataNetworkProxy messages trigger transport recovery even when codes is null", () => {
  const localizedCases: Array<{ locale: string; label: string; message: string }> = [
    { locale: "zh-CN", label: "LICSAR_JASMIN_UNAVAILABLE", message: zhCnErrors.bridge.LICSAR_JASMIN_UNAVAILABLE },
    { locale: "en", label: "LICSAR_JASMIN_UNAVAILABLE", message: enErrors.bridge.LICSAR_JASMIN_UNAVAILABLE },
    { locale: "ja", label: "LICSAR_JASMIN_UNAVAILABLE", message: jaErrors.bridge.LICSAR_JASMIN_UNAVAILABLE },
    { locale: "zh-CN", label: "LICSAR_UPSTREAM_TIMEOUT", message: zhCnErrors.bridge.LICSAR_UPSTREAM_TIMEOUT },
    { locale: "en", label: "LICSAR_UPSTREAM_TIMEOUT", message: enErrors.bridge.LICSAR_UPSTREAM_TIMEOUT },
    { locale: "ja", label: "LICSAR_UPSTREAM_TIMEOUT", message: jaErrors.bridge.LICSAR_UPSTREAM_TIMEOUT },
    { locale: "zh-CN", label: "LICSAR_TRACK_DISCOVERY_FAILED", message: zhCnErrors.bridge.LICSAR_TRACK_DISCOVERY_FAILED },
    { locale: "en", label: "LICSAR_TRACK_DISCOVERY_FAILED", message: enErrors.bridge.LICSAR_TRACK_DISCOVERY_FAILED },
    { locale: "ja", label: "LICSAR_TRACK_DISCOVERY_FAILED", message: jaErrors.bridge.LICSAR_TRACK_DISCOVERY_FAILED },
    { locale: "zh-CN", label: "openGeodataNetworkProxy", message: zhCnErrors.bridgeText.openGeodataNetworkProxy },
    { locale: "en", label: "openGeodataNetworkProxy", message: enErrors.bridgeText.openGeodataNetworkProxy },
    { locale: "ja", label: "openGeodataNetworkProxy", message: jaErrors.bridgeText.openGeodataNetworkProxy },
  ];

  const defaults = getDefaultNetworkProxySettings();
  for (const tc of localizedCases) {
    assert.equal(
      isNetworkTransportFailure({ codes: null, message: tc.message }),
      true,
      `${tc.locale} ${tc.label} must be classified as a network transport failure when codes is null`,
    );
    assert.equal(
      shouldOfferSwitchToSystemProxyRetry({
        globalMode: defaults.global_mode,
        sourceOverrides: { ...defaults.source_overrides, comet_licsar: "direct" },
        channelId: "comet_licsar",
        codes: null,
        message: tc.message,
      }),
      true,
      `${tc.locale} ${tc.label} must offer switch-to-system-proxy retry when channel is direct`,
    );
    assert.equal(
      shouldOfferSwitchToSystemProxyRetry({
        globalMode: defaults.global_mode,
        sourceOverrides: defaults.source_overrides,
        channelId: "comet_licsar",
        codes: null,
        message: tc.message,
      }),
      false,
      `${tc.locale} ${tc.label} must not offer switch-to-system-proxy retry when channel is already system`,
    );
  }

  // Structured code recognition for Step-1 CMR track discovery failures while still excluding 4xx HTTP errors.
  assert.equal(
    isNetworkTransportFailure({ codes: ["LICSAR_TRACK_DISCOVERY_FAILED"], message: null }),
    true,
  );
  assert.equal(
    isNetworkTransportFailure({
      codes: ["LICSAR_TRACK_DISCOVERY_FAILED"],
      message: `${enErrors.bridge.LICSAR_TRACK_DISCOVERY_FAILED} (HTTP 403)`,
    }),
    false,
  );
  assert.equal(
    isNetworkTransportFailure({
      codes: null,
      message: `${enErrors.bridge.LICSAR_TRACK_DISCOVERY_FAILED} (HTTP 429)`,
    }),
    false,
  );

  // All-404 LICSAR_UPSTREAM_NOT_FOUND must never be treated as a transport failure or trigger proxy-retry prompts.
  assert.equal(
    isNetworkTransportFailure({ codes: ["LICSAR_UPSTREAM_NOT_FOUND"], message: null }),
    false,
  );
  assert.equal(
    shouldOfferSwitchToSystemProxyRetry({
      globalMode: defaults.global_mode,
      sourceOverrides: { ...defaults.source_overrides, comet_licsar: "direct" },
      channelId: "comet_licsar",
      codes: ["LICSAR_UPSTREAM_NOT_FOUND"],
      message: null,
    }),
    false,
  );
  for (const [locale, text] of [
    ["zh-CN", zhCnErrors.bridge.LICSAR_UPSTREAM_NOT_FOUND],
    ["en", enErrors.bridge.LICSAR_UPSTREAM_NOT_FOUND],
    ["ja", jaErrors.bridge.LICSAR_UPSTREAM_NOT_FOUND],
  ] as const) {
    for (const msg of [text, `${text} (HTTP 404)`]) {
      assert.equal(
        isNetworkTransportFailure({ codes: ["LICSAR_UPSTREAM_NOT_FOUND"], message: msg }),
        false,
        `${locale} LICSAR_UPSTREAM_NOT_FOUND with code must return false`,
      );
      assert.equal(
        isNetworkTransportFailure({ codes: null, message: msg }),
        false,
        `${locale} LICSAR_UPSTREAM_NOT_FOUND without code must return false`,
      );
      assert.equal(
        shouldOfferSwitchToSystemProxyRetry({
          globalMode: defaults.global_mode,
          sourceOverrides: { ...defaults.source_overrides, comet_licsar: "direct" },
          channelId: "comet_licsar",
          codes: ["LICSAR_UPSTREAM_NOT_FOUND"],
          message: msg,
        }),
        false,
        `${locale} LICSAR_UPSTREAM_NOT_FOUND must not offer proxy-retry prompt`,
      );
    }
  }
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
      "public_data",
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
