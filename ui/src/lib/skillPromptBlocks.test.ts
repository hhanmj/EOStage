import assert from "node:assert/strict";
import test from "node:test";
import {
  extractSkillFrontmatterIds,
  looksLikeSkillPromptBlock,
  stripSkillPromptBlocks,
} from "./skillPromptBlocks.ts";

const radarSkillBlock =
  "---\n" +
  "name: radar-satellite-analysis\n" +
  'description: "SAR & radar satellite analysis"\n' +
  "license: GPL-3.0-or-later\n" +
  "---\n" +
  "\n" +
  "# Radar & SAR Satellite Analysis\n" +
  "\n" +
  "## Trigger\n" +
  "\n" +
  "Activate this skill whenever drafting SAR pairs.\n";

test("looksLikeSkillPromptBlock detects SKILL.md frontmatter blocks and injection prefixes only", () => {
  assert.equal(looksLikeSkillPromptBlock(""), false);
  assert.equal(looksLikeSkillPromptBlock("对比 2025-07 与 2025-08 的影像"), false);
  assert.equal(looksLikeSkillPromptBlock("对比 2025-07 与 2025-08\n---\nname 字段说明"), false);
  assert.equal(looksLikeSkillPromptBlock(radarSkillBlock), true);
  assert.equal(looksLikeSkillPromptBlock(`用户问题\n\n${radarSkillBlock}`), true);
  assert.equal(
    looksLikeSkillPromptBlock("用户问题\n\n[工作流/技能: SAR 与雷达卫星分析]\n正文"),
    true
  );
});

test("extractSkillFrontmatterIds lists embedded SKILL.md names once each", () => {
  assert.deepEqual(extractSkillFrontmatterIds(""), []);
  assert.deepEqual(extractSkillFrontmatterIds("普通对话"), []);
  assert.deepEqual(extractSkillFrontmatterIds(radarSkillBlock), ["radar-satellite-analysis"]);
  const s1Block = radarSkillBlock.replace("radar-satellite-analysis", "s1-tops-burst");
  assert.deepEqual(
    extractSkillFrontmatterIds(`问题\n\n${radarSkillBlock}\n\n${s1Block}\n\n${s1Block}`),
    ["radar-satellite-analysis", "s1-tops-burst"]
  );
  assert.deepEqual(
    extractSkillFrontmatterIds("[工作流/技能: SAR 与雷达卫星分析]\n正文"),
    []
  );
});

test("stripSkillPromptBlocks removes injected skill blocks and keeps user text", () => {
  // Message sent through the composer: user text + "\n\n" + trimmed SKILL.md.
  assert.equal(
    stripSkillPromptBlocks(`草稿持久化 789\n\n${radarSkillBlock.trim()}`),
    "草稿持久化 789"
  );
  // Untrimmed draft / restored draft.
  assert.equal(
    stripSkillPromptBlocks(`  草稿持久化   789  \n\n${radarSkillBlock}`),
    "  草稿持久化   789"
  );
  // Skill block only (no user text) collapses to an empty string.
  assert.equal(stripSkillPromptBlocks(radarSkillBlock), "");
  assert.equal(stripSkillPromptBlocks(radarSkillBlock.trim()), "");
  assert.equal(stripSkillPromptBlocks(`\n\n${radarSkillBlock}`), "");
  // CRLF line endings and the formatSkillInjectionPrompt prefix are handled too.
  assert.equal(
    stripSkillPromptBlocks(`检查 Sentinel-1\r\n\r\n${radarSkillBlock.replace(/\n/g, "\r\n")}`),
    "检查 Sentinel-1"
  );
  assert.equal(
    stripSkillPromptBlocks("匹配精密轨道\n\n[工作流/技能: SAR 与雷达卫星分析]\n正文"),
    "匹配精密轨道"
  );
  // Plain user text (including markdown rules) is returned unchanged.
  const plain = "对比 2025-07 与 2025-08\n---\nname 字段说明";
  assert.equal(stripSkillPromptBlocks(plain), plain);
  assert.equal(stripSkillPromptBlocks(""), "");
  // Idempotent.
  const once = stripSkillPromptBlocks(`问题\n\n${radarSkillBlock}`);
  assert.equal(stripSkillPromptBlocks(once), once);
});