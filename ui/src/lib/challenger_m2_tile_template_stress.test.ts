import "../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test from "node:test";

function tileUrlWithUserToken(template: string, token: string): string {
  return template.replaceAll("{token}", encodeURIComponent(token.trim()));
}

test("tileUrlWithUserToken handles special characters, spaces, and encoding", () => {
  const template = "https://t{s}.tianditu.gov.cn/DataServer?T=img_w&x={x}&y={y}&l={z}&tk={token}";

  // Standard token
  const t1 = tileUrlWithUserToken(template, "token123");
  assert.equal(
    t1,
    "https://t{s}.tianditu.gov.cn/DataServer?T=img_w&x={x}&y={y}&l={z}&tk=token123"
  );

  // Token with padding spaces
  const t2 = tileUrlWithUserToken(template, "   paddedToken   ");
  assert.equal(
    t2,
    "https://t{s}.tianditu.gov.cn/DataServer?T=img_w&x={x}&y={y}&l={z}&tk=paddedToken"
  );

  // Token with URL reserved characters
  const t3 = tileUrlWithUserToken(template, "abc+def/ghi=jkl?mno&pqr");
  assert.equal(
    t3,
    "https://t{s}.tianditu.gov.cn/DataServer?T=img_w&x={x}&y={y}&l={z}&tk=abc%2Bdef%2Fghi%3Djkl%3Fmno%26pqr"
  );

  // Multi-occurrence token template
  const multiTemplate = "https://server.org/{token}/tiles/{z}/{x}/{y}?auth={token}";
  const t4 = tileUrlWithUserToken(multiTemplate, "my-token");
  assert.equal(
    t4,
    "https://server.org/my-token/tiles/{z}/{x}/{y}?auth=my-token"
  );
});
