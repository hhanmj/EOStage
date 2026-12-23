/**
 * skillPromptBlocks.ts
 * Shared detection, id extraction and stripping for injected skill prompt blocks:
 * the composer's embedded SKILL.md block (YAML frontmatter `---\nname: <slug>`) and
 * the `formatSkillInjectionPrompt` prefix (`[工作流/技能: <name>]`).
 *
 * Kept free of alias/type imports so pure logic modules loaded by node:test unit
 * suites (for example `shell/api/agentHistoryLogic.ts`) can reuse it directly.
 */

const SKILL_PROMPT_BLOCK_RE = /(?:\[\u5de5\u4f5c\u6d41\/\u6280\u80fd: |(?:^|\n)---\r?\nname:\s*[a-z0-9-]+)/;
const SKILL_FRONTMATTER_ID_RE = /(?:^|\n)---\r?\nname:\s*([a-z0-9][a-z0-9-]*)/g;
const SKILL_BLOCK_START_RE =
  /(?:^|\n)(?:---\r?\nname:\s*[a-z0-9][a-z0-9-]*|\[\u5de5\u4f5c\u6d41\/\u6280\u80fd: )/;

export function looksLikeSkillPromptBlock(text: string): boolean {
  return Boolean(text) && SKILL_PROMPT_BLOCK_RE.test(text);
}

/** Skill ids named by SKILL.md frontmatter blocks embedded in `text`. */
export function extractSkillFrontmatterIds(text: string): string[] {
  if (!text) return [];
  const ids = new Set<string>();
  for (const match of text.matchAll(SKILL_FRONTMATTER_ID_RE)) {
    if (match[1]) ids.add(match[1]);
  }
  return Array.from(ids);
}

/**
 * Remove injected skill prompt blocks from `text`, keeping the user's own text.
 *
 * Composer drafts and sent messages append skill prompt blocks after the user's
 * text (`reconstructPromptWithSkills`), so everything from the first SKILL.md
 * frontmatter block or `[工作流/技能: ` prompt prefix onward is skill payload and
 * is dropped. Trailing whitespace left before the block is trimmed.
 */
export function stripSkillPromptBlocks(text: string): string {
  if (!text) return "";
  const match = SKILL_BLOCK_START_RE.exec(text);
  if (!match) return text;
  return text.slice(0, match.index).replace(/\s+$/, "");
}