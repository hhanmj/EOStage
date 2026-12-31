import assert from "node:assert/strict";
import test from "node:test";
import { MESSAGES } from "./locales.ts";
import { recommendedPlaceLabelModeForBasemap } from "../lib/mapPlaceLabels.ts";
import type { Locale } from "./types.ts";

function flatten(value: unknown, prefix = ""): Map<string, string> {
  const entries = new Map<string, string>();
  for (const [key, child] of Object.entries(value as Record<string, unknown>)) {
    const path = prefix ? `${prefix}.${key}` : key;
    if (typeof child === "string") entries.set(path, child);
    else {
      for (const [nested, text] of flatten(child, path)) entries.set(nested, text);
    }
  }
  return entries;
}

function placeholders(template: string): string[] {
  return [...template.matchAll(/\{([A-Za-z0-9_]+)\}/g)].map((match) => match[1]).sort();
}

for (const locale of ["en", "ja"] as const satisfies readonly Locale[]) {
  test(`${locale} has every non-empty zh-CN message with matching placeholders`, () => {
    const translated = flatten(MESSAGES[locale]);
    for (const [key, source] of flatten(MESSAGES["zh-CN"])) {
      const message = translated.get(key);
      assert.equal(typeof message, "string", `${locale} is missing ${key}`);
      assert.ok(message.trim(), `${locale} has an empty message at ${key}`);
      assert.deepEqual(placeholders(message), placeholders(source), `${locale} placeholders differ at ${key}`);
    }
  });
}

test("ja locale has no Simplified-Chinese-only characters or untranslated English orbit labels", () => {
  const simplifiedOnly = /[为这那哪么什吗呢吧啊哦请您们还选设确认删网络错误败载击个没时仅页张项级图层线输显隐开关启继续试导详态进结标签类间录夹账码权凭证统检验编辑复闭发处执运无暂许说帮]/;
  const ja = flatten(MESSAGES.ja);
  const zh = flatten(MESSAGES["zh-CN"]);

  for (const [key, value] of ja) {
    // 「陥没」 is a standard Japanese geoscience kanji compound sharing U+6CA1.
    const sanitized = value.replaceAll("陥没", "");
    assert.equal(
      simplifiedOnly.test(sanitized),
      false,
      `ja.${key} contains Simplified-Chinese-only character: ${JSON.stringify(value)}`,
    );
    const zhValue = zh.get(key);
    if (zhValue && value === zhValue && /[\u4e00-\u9fff]/.test(value)) {
      const cjkCount = (value.match(/[\u4e00-\u9fff]/g) ?? []).length;
      assert.ok(
        cjkCount <= 6,
        `ja.${key} is identical to zh-CN with ${cjkCount} CJK chars: ${JSON.stringify(value)}`,
      );
    }
  }

  assert.notEqual(MESSAGES.ja.mapWorkbench.row.ascending, "Ascending");
  assert.notEqual(MESSAGES.ja.mapWorkbench.row.descending, "Descending");
  assert.notEqual(MESSAGES.ja.panels.map.ascending, "Ascending");
  assert.notEqual(MESSAGES.ja.panels.map.descending, "Descending");
});

test("missingAccountsBody uses general search/download wording without precise-orbit claims", () => {
  assert.equal(
    MESSAGES["zh-CN"].agent.workbench.missingAccountsBody,
    "未配置 {accounts} 账号，补充后可开启对应数据源的检索与下载",
  );
  assert.equal(
    MESSAGES.en.agent.workbench.missingAccountsBody,
    "Missing accounts for {accounts}. Add them to enable search and download for those data sources.",
  );
  assert.equal(
    MESSAGES.ja.agent.workbench.missingAccountsBody,
    "{accounts} アカウントが未設定です。設定すると対象データソースの検索・ダウンロードが利用できます。",
  );
  assert.doesNotMatch(MESSAGES["zh-CN"].agent.workbench.missingAccountsBody, /精轨配准/);
  assert.doesNotMatch(MESSAGES.en.agent.workbench.missingAccountsBody, /precise orbit/i);
  assert.doesNotMatch(MESSAGES.ja.agent.workbench.missingAccountsBody, /精密軌道/);
});

test("v0.2.0 UI polish: Home SAR card drops precise-orbit claim, InSAR labels drop raw internal IDs, and light hillshade uses terrain labels", () => {
  assert.doesNotMatch(MESSAGES["zh-CN"].agent.homeStarters.sarTitle, /精轨配准/);
  assert.doesNotMatch(MESSAGES.en.agent.homeStarters.sarTitle, /orbit co-registration/i);
  assert.doesNotMatch(MESSAGES.ja.agent.homeStarters.sarTitle, /精密軌道/);

  for (const locale of ["zh-CN", "en", "ja"] as const) {
    const panels = MESSAGES[locale].panels;
    assert.doesNotMatch(panels.hyp3.presetSolidEarthTidesLabel, /solidEarthTides/);
    assert.doesNotMatch(panels.hyp3.presetDerampLabel, /deramp/);
    assert.doesNotMatch(panels.hyp3.presetTopoResidualLabel, /topographicResidual/);
    assert.doesNotMatch(panels.insarProject.bucketInputs, /01_Inputs/);
    assert.doesNotMatch(panels.insarProject.bucketRslcPool, /02_RSLC_Pool/);
    assert.doesNotMatch(panels.insarProject.bucketIfgStacks, /03_Ifg_Stacks/);
    assert.doesNotMatch(panels.insarProject.bucketInversionRuns, /04_Inversion_Runs/);
    assert.doesNotMatch(panels.insarSop.sop03Label, /SOP-03/);
    assert.ok(MESSAGES[locale].shell.titlebar.routes.insar.includes("Beta"));
  }

  assert.equal(recommendedPlaceLabelModeForBasemap("arcgisHillshade"), "terrain");
  assert.equal(recommendedPlaceLabelModeForBasemap("arcgisTopo"), "terrain");
  assert.equal(recommendedPlaceLabelModeForBasemap("arcgisHillshadeDark"), "image");
  assert.equal(recommendedPlaceLabelModeForBasemap("arcgisSatellite"), "image");
  assert.equal(recommendedPlaceLabelModeForBasemap("cartoLight"), "image");
});
