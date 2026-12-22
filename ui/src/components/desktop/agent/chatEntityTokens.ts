/**
 * chatEntityTokens.ts
 * Lossless parser for inline /skill, @dataset, and #AOI tokens plus
 * selected builtin/custom skill prompt extraction for AgentComposer & chat bubbles.
 */

import type { AgentSkill } from "@/lib/agentSkills";

export type ChatEntityTokenKind = "text" | "skill" | "dataset" | "aoi";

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
 * Extract selected skills whose prompt block appears verbatim in `rawValue`,
 * leaving clean editable user text without mutating external prompt contracts.
 *
 * A skill matches through its current `prompt` or any of its `promptAliases`, so a
 * capsule stays visible while a lazily loaded SKILL.md replaces the placeholder
 * block in the draft.
 */
export function extractSelectedSkillsFromPrompt(
  rawValue: string,
  skills: readonly AgentSkill[]
): { selectedSkills: AgentSkill[]; cleanText: string } {
  if (!rawValue || skills.length === 0) {
    return { selectedSkills: [], cleanText: rawValue };
  }

  const candidates = skills
    .flatMap((skill) =>
      Array.from(
        new Set([skill.prompt, ...(skill.promptAliases ?? [])].filter(Boolean)),
      )
        .filter((text) => text.trim().length >= 8)
        .map((text) => ({ text, skill })),
    )
    .sort((a, b) => b.text.length - a.text.length);

  let working = rawValue;
  const found: Array<{ pos: number; skill: AgentSkill }> = [];
  const matchedSkillIds = new Set<string>();

  for (const { text, skill } of candidates) {
    let idx = working.indexOf(text);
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
      idx = working.indexOf(text);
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
