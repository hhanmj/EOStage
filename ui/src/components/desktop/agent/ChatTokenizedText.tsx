/**
 * ChatTokenizedText.tsx
 * Renders user prompt / composer entities (/skill, @dataset, #AOI) as compact chips
 * while preserving exact readable text semantics.
 */

import React, { useEffect, useMemo, useState } from "react";
import { useI18n } from "@/i18n";
import {
  BUILTIN_SKILLS,
  getAgentSkills,
  getHydratedBuiltinSkillPrompt,
  hydrateAllBuiltinSkillPrompts,
  subscribeSkillHydration,
  type AgentSkill,
} from "@/lib/agentSkills";
import { localizeAgentSkillForDisplay } from "@/lib/pluginsLocale";
import { cn } from "@/lib/utils";
import {
  extractSelectedSkillsFromPrompt,
  tokenizeChatEntities,
} from "./chatEntityTokens";

export interface ChatTokenizedTextProps {
  text: string;
  skills?: readonly AgentSkill[];
  className?: string;
}

/**
 * A saved message carrying an injected skill prompt block, either the composer's
 * SKILL.md block (YAML frontmatter) or the `formatSkillInjectionPrompt` prefix.
 */
const SKILL_PROMPT_BLOCK_RE = /(?:\[工作流\/技能: |(?:^|\n)---\r?\nname:\s*[a-z0-9-]+)/;

export function ChatTokenizedText({
  text,
  skills,
  className,
}: ChatTokenizedTextProps) {
  const { locale } = useI18n();
  const [hydrationVersion, setHydrationVersion] = useState(0);

  useEffect(
    () => subscribeSkillHydration(() => setHydrationVersion((v) => v + 1)),
    []
  );

  // History bubbles render messages saved with the full SKILL.md, but the lazy
  // payload chunk may never have been loaded in this session yet. Hydrate on
  // demand so the bubble folds into a capsule instead of showing raw SKILL.md.
  const needsSkillHydration = useMemo(() => {
    if (skills) return false;
    if (!SKILL_PROMPT_BLOCK_RE.test(text)) return false;
    // eslint-disable-next-line react-hooks/exhaustive-deps
    return BUILTIN_SKILLS.some((skill) => !getHydratedBuiltinSkillPrompt(skill.id));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [text, skills, hydrationVersion]);

  useEffect(() => {
    if (!needsSkillHydration) return;
    void hydrateAllBuiltinSkillPrompts();
  }, [needsSkillHydration]);

  const availableSkills = useMemo(
    () => (skills ?? getAgentSkills()).map((s) => localizeAgentSkillForDisplay(s, locale)),
    // hydrationVersion re-reads the hydrated SKILL.md prompts
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [skills, locale, hydrationVersion]
  );
  const { selectedSkills, cleanText } = extractSelectedSkillsFromPrompt(
    text,
    availableSkills
  );
  const segments = tokenizeChatEntities(cleanText);

  return (
    <span className={cn("whitespace-pre-wrap break-words", className)}>
      {selectedSkills.length > 0 && (
        <span className="inline-flex flex-wrap items-center gap-1 mr-1.5 align-middle">
          {selectedSkills.map((skill) => (
            <span
              key={skill.id}
              data-token-kind="skill"
              className="sp-chat-token-chip sp-chat-token-chip--skill"
            >
              {skill.name}
            </span>
          ))}
        </span>
      )}
      {segments.map((seg, idx) =>
        seg.kind === "text" ? (
          <React.Fragment key={idx}>{seg.value}</React.Fragment>
        ) : (
          <span
            key={idx}
            data-token-kind={seg.kind}
            className={cn(
              "sp-chat-token-chip",
              seg.kind === "skill" && "sp-chat-token-chip--skill",
              seg.kind === "dataset" && "sp-chat-token-chip--dataset",
              seg.kind === "aoi" && "sp-chat-token-chip--aoi"
            )}
          >
            {seg.value}
          </span>
        )
      )}
    </span>
  );
}
