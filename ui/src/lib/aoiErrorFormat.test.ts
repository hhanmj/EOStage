import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import { setCurrentLocale } from "../i18n/index.ts";
import { MESSAGES } from "../i18n/locales.ts";
import { formatBridgeErrorValue } from "./bridgeErrorFormat.ts";

afterEach(() => {
  setCurrentLocale("zh-CN");
});

const UNCERTAIN_ZH = MESSAGES["zh-CN"].errors.messageKeys.application_service.unavailable;

test("formatBridgeErrorValue surfaces readable AOI validation errors in zh-CN, en, and ja", () => {
  setCurrentLocale("zh-CN");
  assert.equal(
    formatBridgeErrorValue({
      code: "V3_APPLICATION_INVALID_REQUEST",
      context: "AOI_GEOMETRY_INVALID: KML Polygon ring 点数不足",
    }),
    "KML Polygon ring 点数不足",
  );
  assert.equal(
    formatBridgeErrorValue({
      code: "AOI_FORMAT_UNSUPPORTED",
      context: "AOI 只支持 GeoJSON、JSON、Shapefile (.shp 或 .zip)、KML 或 KMZ",
    }),
    "AOI 只支持 GeoJSON、JSON、Shapefile (.shp 或 .zip)、KML 或 KMZ",
  );
  assert.equal(
    formatBridgeErrorValue({ code: "AOI_GEOMETRY_INVALID", context: "" }),
    MESSAGES["zh-CN"].errors.bridgeText.aoiGeometryInvalid,
  );
  assert.equal(
    formatBridgeErrorValue({ code: "AOI_FORMAT_UNSUPPORTED", context: "" }),
    MESSAGES["zh-CN"].errors.bridgeText.aoiFormatUnsupported,
  );
  assert.equal(
    formatBridgeErrorValue({ code: "AOI_PREVIEW_INVALID", context: "" }),
    MESSAGES["zh-CN"].errors.bridgeText.aoiImportFailedFallback,
  );
  assert.equal(
    formatBridgeErrorValue({ code: "AOI_NORMALIZE_INVALID", context: "" }),
    MESSAGES["zh-CN"].errors.bridgeText.aoiNormalizeFailedFallback,
  );

  setLocaleForAssertion("en");
  const enMsg = formatBridgeErrorValue({
    code: "V3_APPLICATION_INVALID_REQUEST",
    context: "AOI_GEOMETRY_INVALID: KML Polygon ring 点数不足",
  });
  assert.equal(enMsg, MESSAGES.en.errors.bridgeText.aoiGeometryInvalid);
  assert.doesNotMatch(enMsg, /valid response from the background/i);

  setLocaleForAssertion("ja");
  const jaMsg = formatBridgeErrorValue({
    code: "AOI_FORMAT_UNSUPPORTED",
    context: "AOI 只支持 GeoJSON、JSON、Shapefile (.shp 或 .zip)、KML 或 KMZ",
  });
  assert.equal(jaMsg, MESSAGES.ja.errors.bridgeText.aoiFormatUnsupported);
});

function setLocaleForAssertion(locale: "zh-CN" | "en" | "ja") {
  setCurrentLocale(locale);
}

test("formatBridgeErrorValue preserves safe parenthetical Chinese AOI details and hides unsafe ones", () => {
  setCurrentLocale("zh-CN");
  assert.equal(
    formatBridgeErrorValue({
      code: "AOI_GEOMETRY_INVALID",
      context: "AOI 几何拓扑无效，无法完成布尔合并（存在自相交）",
    }),
    "AOI 几何拓扑无效，无法完成布尔合并（存在自相交）",
  );
  assert.equal(
    formatBridgeErrorValue({
      code: "AOI_GEOMETRY_INVALID",
      context: "token=secret-value",
    }),
    MESSAGES["zh-CN"].errors.bridgeText.aoiGeometryInvalid,
  );
});

test("formatBridgeErrorValue preserves genuine V3_APPLICATION_UNAVAILABLE and never duplicates AOI context", () => {
  setCurrentLocale("zh-CN");
  assert.equal(
    formatBridgeErrorValue({
      code: "V3_APPLICATION_UNAVAILABLE",
      error: UNCERTAIN_ZH,
    }),
    UNCERTAIN_ZH,
  );
  const singleFormatted = formatBridgeErrorValue({
    code: "V3_APPLICATION_INVALID_REQUEST",
    error: "矢量文件预览失败",
    context: "AOI_GEOMETRY_INVALID: KML Polygon ring 点数不足",
  });
  assert.equal(singleFormatted, "KML Polygon ring 点数不足");
  assert.equal(singleFormatted.split("KML Polygon ring 点数不足").length - 1, 1);
});
