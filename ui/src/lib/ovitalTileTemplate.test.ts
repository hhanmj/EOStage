import { test } from "node:test";
import assert from "node:assert/strict";
import {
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

test("parseOvitalTileTemplate supports raw TMS {$inv_y} URLs and fails closed on quadkey or missing placeholders", () => {
  const tms = parseOvitalTileTemplate("https://tiles.example.org/tms/{$z}/{$x}/{$inv_y}.png");
  assert.equal(tms.ok, true);
  if (tms.ok) {
    assert.equal(tms.urlTemplate, "https://tiles.example.org/tms/{z}/{x}/{-y}.png");
  }

  const badQuad = parseOvitalTileTemplate("https://ecn.t0.tiles.virtualearth.net/tiles/a{$q}.jpeg");
  assert.equal(badQuad.ok, false);

  const missingZ = parseOvitalTileTemplate("https://tiles.example.org/{x}/{y}.png");
  assert.equal(missingZ.ok, false);

  const plainHttp = parseOvitalTileTemplate("http://example.org/{z}/{x}/{y}.png");
  assert.equal(plainHttp.ok, false);
  assert.ok(!plainHttp.ok && plainHttp.error.includes("https://"));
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
