import assert from "node:assert/strict";
import test from "node:test";
import {
  estimateDisplayWidth,
  formatFilenameMiddleEllipsis,
  splitFilenameMiddle,
} from "./filenameTruncate.ts";

test("splitFilenameMiddle preserves .md extension on long English filenames", () => {
  const names = [
    "card-12-publication-cartography-standards.md",
    "atmospheric-orbit-error-mitigation.md",
    "spatial-cv-protocol.md",
    "landsat-s2-cloud-mask-boundaries.md",
  ];
  for (const name of names) {
    const [head, tail] = splitFilenameMiddle(name);
    assert.equal(head + tail, name);
    assert.ok(head.length > 0, `expected non-empty head for ${name}`);
    assert.ok(tail.endsWith(".md"), `expected tail to preserve .md for ${name}, got "${tail}"`);
  }
});

test("splitFilenameMiddle preserves .md extension on Chinese and mixed filenames", () => {
  const cjkLong = "超高精度滑坡形变干涉测量操作规程说明文档.md";
  const [head, tail] = splitFilenameMiddle(cjkLong);
  assert.equal(head + tail, cjkLong);
  assert.ok(tail.endsWith(".md"));
  assert.ok(head.length >= 2);

  const cjkMedium = "参考文档操作说明.md";
  const [mHead, mTail] = splitFilenameMiddle(cjkMedium);
  assert.equal(mHead + mTail, cjkMedium);
  assert.ok(mTail.endsWith(".md"));

  const mixed = "Sentinel1_滑坡形变监测参考手册_v2.md";
  const [xHead, xTail] = splitFilenameMiddle(mixed);
  assert.equal(xHead + xTail, mixed);
  assert.ok(xTail.endsWith(".md"));
});

test("splitFilenameMiddle leaves short filenames and dotfiles intact", () => {
  assert.deepEqual(splitFilenameMiddle(""), ["", ""]);
  assert.deepEqual(splitFilenameMiddle("SKILL.md"), ["SKILL.md", ""]);
  assert.deepEqual(splitFilenameMiddle("fields.md"), ["fields.md", ""]);
  assert.deepEqual(splitFilenameMiddle("a.md"), ["a.md", ""]);
  assert.deepEqual(splitFilenameMiddle(".gitignore"), [".gitignore", ""]);
});

test("splitFilenameMiddle preserves surrogate pairs and non-md extensions", () => {
  const withEmoji = "🛰️🌍geoscience-analysis-reference-protocol.yaml";
  const [head, tail] = splitFilenameMiddle(withEmoji);
  assert.equal(head + tail, withEmoji);
  assert.equal(Array.from(head).join(""), head);
  assert.equal(Array.from(tail).join(""), tail);
  assert.ok(tail.endsWith(".yaml"));

  const noExt = "very-long-reference-identifier-without-extension";
  const [nHead, nTail] = splitFilenameMiddle(noExt);
  assert.equal(nHead + nTail, noExt);
  assert.ok(nHead.length > 0 && nTail.length > 0);
});

test("formatFilenameMiddleEllipsis enforces display width budget while keeping .md", () => {
  const eng = "card-12-publication-cartography-standards.md";
  const engTrunc = formatFilenameMiddleEllipsis(eng, 24);
  assert.ok(engTrunc.includes("\u2026"));
  assert.ok(engTrunc.endsWith(".md"));
  assert.ok(estimateDisplayWidth(engTrunc) <= 24);

  const cjk = "超高精度滑坡形变干涉测量操作规程说明文档.md";
  const cjkTrunc = formatFilenameMiddleEllipsis(cjk, 22);
  assert.ok(cjkTrunc.includes("\u2026"));
  assert.ok(cjkTrunc.endsWith(".md"));
  assert.ok(estimateDisplayWidth(cjkTrunc) <= 22);

  const shortName = "catalog.md";
  assert.equal(formatFilenameMiddleEllipsis(shortName, 24), shortName);

  const tinyBudget = formatFilenameMiddleEllipsis("very-long-name.md", 6);
  assert.ok(tinyBudget.endsWith(".md"));
  assert.ok(tinyBudget.includes("\u2026"));
});
