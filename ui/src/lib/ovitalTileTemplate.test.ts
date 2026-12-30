import { test } from "node:test";
import assert from "node:assert/strict";
import {
  detectAndConvertOvitalUrl,
  parseCustomTileHeadersText,
  parseOvitalTileTemplate,
} from "./ovitalTileTemplate.ts";

test("parseOvitalTileTemplate normalizes Ovital JSON templates, placeholders, GCJ-02, and headers", () => {
  const sample = JSON.stringify({
    name: "Custom City Imagery",
    url: "https://webst0{$s}.is.autonavi.com/appmaptile?style=6&x={$x}&y={$y}&z={$z}",
    coord_type: "gcj02",
    referer: "https://www.ovital.com/",
    user_agent: "ScenePort-Custom/1.0",
    headers: {
      "X-Tile-Key": "demo-token-123",
    },
    maxLevel: 18,
  });
  const parsed = parseOvitalTileTemplate(sample);
  assert.equal(parsed.ok, true);
  if (!parsed.ok) return;
  assert.equal(
    parsed.urlTemplate,
    "https://webst0{s}.is.autonavi.com/appmaptile?style=6&x={x}&y={y}&z={z}",
  );
  assert.equal(parsed.coordSys, "gcj02");
  assert.equal(parsed.maxZoom, 18);
  assert.ok(parsed.headersText.includes("X-Tile-Key: demo-token-123"));
  assert.ok(parsed.headersText.includes("Referer: https://www.ovital.com/"));
  assert.ok(parsed.headersText.includes("User-Agent: ScenePort-Custom/1.0"));
});

test("parseOvitalTileTemplate supports TMS {$inv_y}/{$tms_y}, QuadKey {$q}, and fails closed on missing placeholders or plain http", () => {
  const tms = parseOvitalTileTemplate("https://tiles.example.org/tms/{$z}/{$x}/{$inv_y}.png");
  assert.equal(tms.ok, true);
  if (tms.ok) {
    assert.equal(tms.urlTemplate, "https://tiles.example.org/tms/{z}/{x}/{-y}.png");
  }

  const tmsAlias = parseOvitalTileTemplate("https://tiles.example.org/tms/{$z}/{$x}/{$tms_y}.png");
  assert.equal(tmsAlias.ok, true);
  if (tmsAlias.ok) {
    assert.equal(tmsAlias.urlTemplate, "https://tiles.example.org/tms/{z}/{x}/{-y}.png");
  }

  const quadKey = parseOvitalTileTemplate("https://ecn.t{$s}.tiles.virtualearth.net/tiles/a{$q}.jpeg");
  assert.equal(quadKey.ok, true);
  if (quadKey.ok) {
    assert.equal(
      quadKey.urlTemplate,
      "https://ecn.t{s}.tiles.virtualearth.net/tiles/a{q}.jpeg",
    );
  }

  const missingZ = parseOvitalTileTemplate("https://tiles.example.org/{x}/{y}.png");
  assert.equal(missingZ.ok, false);

  const plainHttp = parseOvitalTileTemplate("http://example.org/{z}/{x}/{y}.png");
  assert.equal(plainHttp.ok, false);
  assert.ok(!plainHttp.ok && plainHttp.error.includes("https://"));
});

test("detectAndConvertOvitalUrl auto-detects Ovi tokens for live preview and 1-click conversion", () => {
  const standard = detectAndConvertOvitalUrl("https://tiles.example.org/{z}/{x}/{y}.png");
  assert.equal(standard.detected, false);

  const oviXyz = detectAndConvertOvitalUrl(
    "https://webst0{$s}.is.autonavi.com/appmaptile?style=6&x={$x}&y={$y}&z={$z}",
  );
  assert.equal(oviXyz.detected, true);
  assert.equal(oviXyz.error, null);
  assert.equal(
    oviXyz.convertedUrl,
    "https://webst0{s}.is.autonavi.com/appmaptile?style=6&x={x}&y={y}&z={z}",
  );
  assert.equal(oviXyz.coordSys, "gcj02");
  assert.ok(oviXyz.tokensConverted.includes("{$x}"));
  assert.ok(oviXyz.tokensConverted.includes("{$s}"));

  const oviQuad = detectAndConvertOvitalUrl("https://tiles.example.org/bing/a{$q}.jpg");
  assert.equal(oviQuad.detected, true);
  assert.equal(oviQuad.error, null);
  assert.equal(oviQuad.convertedUrl, "https://tiles.example.org/bing/a{q}.jpg");

  const badOvi = detectAndConvertOvitalUrl("http://tiles.example.org/{$z}/{$x}/{$y}.png");
  assert.equal(badOvi.detected, true);
  assert.ok(badOvi.error && badOvi.error.includes("https://"));
});

test("parseCustomTileHeadersText validates HTTP headers strictly", () => {
  const ok = parseCustomTileHeadersText("# comment\nAuthorization: Bearer abc\nReferer: https://example.org/");
  assert.equal(ok.error, null);
  assert.deepEqual(ok.headers, {
    Authorization: "Bearer abc",
    Referer: "https://example.org/",
  });

  const blockedHost = parseCustomTileHeadersText("Host: evil.example");
  assert.ok(blockedHost.error);

  const badSyntax = parseCustomTileHeadersText("InvalidLineWithoutColon");
  assert.ok(badSyntax.error);

  const tooMany = parseCustomTileHeadersText(
    Array.from({ length: 13 }, (_, i) => `X-H-${i}: 1`).join("\n"),
  );
  assert.ok(tooMany.error);
});
