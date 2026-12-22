/**
 * chatEntityTokens.ts
 * Lossless parser for inline /skill, @dataset, and #AOI tokens plus
 * selected builtin/custom skill prompt extraction for AgentComposer & chat bubbles.
 */

import type { AgentSkill } from "@/lib/agentSkills";

export type ChatEntityTokenKind = "text" | "skill" | "dataset" | "aoi";

/**
 * Matches a message/draft that carries an injected built-in skill prompt block:
 * the composer's SKILL.md block (YAML frontmatter) or the
 * `formatSkillInjectionPrompt` prefix.
 */
const SKILL_PROMPT_BLOCK_RE = /(?:\[\u5de5\u4f5c\u6d41\/\u6280\u80fd: |(?:^|\n)---\r?\nname:\s*[a-z0-9-]+)/;
const SKILL_FRONTMATTER_ID_RE = /(?:^|\n)---\r?\nname:\s*([a-z0-9][a-z0-9-]*)/g;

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

export interface ChatEntitySegment {
  kind: ChatEntityTokenKind;
  value: string;
}

const ENTITY_TOKEN_PATTERN =
  /(?:^|(?<=[\s([（【]))((\/[a-zA-Z\u4e00-\u9fa5][a-zA-Z0-9\u4e00-\u9fa5._-]{1,31})|(@[a-zA-Z0-9\u4e00-\u9fa5][a-zA-Z0-9\u4e00-\u9fa5._-]{1,40})|(#[\p{L}\p{N}_-]{1,32}))(?=$|[\s)\]）】.,;:!?，。；：！？])/gu;

/**
 * Losslessly split message text into plain segments and typed entity chips.
 * Always preserves exact concatenation: segments.map((s) => s.value).join("") === text.
 */
export function tokenizeChatEntities(text: string): ChatEntitySegment[] {
  if (!text) return [];
  const segments: ChatEntitySegment[] = [];
  let cursor = 0;

  for (const match of text.matchAll(ENTITY_TOKEN_PATTERN)) {
    const token = match[1];
    const index = match.index ?? 0;
    if (!token) continue;

    if (index > cursor) {
      segments.push({ kind: "text", value: text.slice(cursor, index) });
    }

    const prefix = token[0];
    const kind: ChatEntityTokenKind =
      prefix === "/" ? "skill" : prefix === "@" ? "dataset" : "aoi";
    segments.push({ kind, value: token });
    cursor = index + token.length;
  }

  if (cursor < text.length) {
    segments.push({ kind: "text", value: text.slice(cursor) });
  }

  return segments;
}

/**
 * Find `needle` in `text` at a block boundary (start/end or whitespace).
 *
 * Skill prompts are injected into drafts and then sent through code paths that
 * trim the message (e.g. `DesktopAgentWorkbench.handleSendMessage`), which drops
 * the SKILL.md trailing newline. Matching trimmed blocks on whitespace boundaries
 * keeps extraction tolerant to that without weakening the exact-prefix contract.
 */
function findSkillBlockIndex(text: string, needle: string, fromIndex: number): number {
  let idx = text.indexOf(needle, fromIndex);
  while (idx !== -1) {
    const before = idx === 0 ? "" : text[idx - 1];
    const after = idx + needle.length >= text.length ? "" : text[idx + needle.length];
    if ((before === "" || /\s/.test(before)) && (after === "" || /\s/.test(after))) {
      return idx;
    }
    idx = text.indexOf(needle, idx + 1);
  }
  return -1;
}

/**
 * Extract selected skills whose prompt block appears verbatim in `rawValue`,
 * leaving clean editable user text without mutating external prompt contracts.
 *
 * A skill matches through its current `prompt` or any of its `promptAliases`, so a
 * capsule stays visible while a lazily loaded SKILL.md replaces the placeholder
 * block in the draft. Candidate prompts are trimmed and matched on block
 * boundaries so a message trimmed by the send path still folds into capsules.
 */
export function extractSelectedSkillsFromPrompt(
  rawValue: string,
  skills: readonly AgentSkill[]
): { selectedSkills: AgentSkill[]; cleanText: string } {
  if (!rawValue || skills.length === 0) {
    return { selectedSkills: [], cleanText: rawValue };
  }

  const candidates = skills
    .flatMap((skill) => {
      const variants = Array.from(
        new Set(
          [skill.prompt, ...(skill.promptAliases ?? [])]
            .filter(Boolean)
            .map((text) => text.trim()),
        ),
      ).filter((text) => text.length >= 8);
      return variants.map((text) => ({ text, skill }));
    })
    .sort((a, b) => b.text.length - a.text.length);

  let working = rawValue;
  const found: Array<{ pos: number; skill: AgentSkill }> = [];
  const matchedSkillIds = new Set<string>();

  for (const { text, skill } of candidates) {
    let idx = findSkillBlockIndex(working, text, 0);
    while (idx !== -1) {
      if (!matchedSkillIds.has(skill.id)) {
        matchedSkillIds.add(skill.id);
        found.push({ pos: idx, skill });
      }
      const before = working.slice(0, idx);
      const after = working.slice(idx + text.length);
      const trimmedBefore = before.replace(/\n{1,2}$/, "");
      const trimmedAfter = after.replace(/^\n{1,2}/, "");
      working =
        trimmedBefore && trimmedAfter
          ? `${trimmedBefore}\n\n${trimmedAfter}`
          : `${trimmedBefore}${trimmedAfter}`;
      idx = findSkillBlockIndex(working, text, 0);
    }
  }

  found.sort((a, b) => a.pos - b.pos);
  return {
    selectedSkills: found.map((entry) => entry.skill),
    cleanText: working,
  };
}

/**
 * Reconstruct the wire prompt string from user text + selected skill blocks.
 */
export function reconstructPromptWithSkills(
  cleanText: string,
  selectedSkills: readonly AgentSkill[]
): string {
  const promptBlocks = selectedSkills.map((s) => s.prompt).filter(Boolean);
  if (promptBlocks.length === 0) return cleanText;
  if (!cleanText.trim()) return promptBlocks.join("\n\n");
  return `${cleanText}\n\n${promptBlocks.join("\n\n")}`;
}
