/**
 * Per-conversation Agent model selection memory.
 *
 * One source of truth for the remembered model selection of every
 * conversation: each session keeps its own entry, conversations without an
 * entry inherit the global default once, and changing the current
 * conversation never overwrites another conversation's choice.
 *
 * The legacy single-key storage ("eostage.agent.modelSelection") is migrated
 * into the global default on first read so existing users keep their last
 * choice as the new-chat default.
 */

import type { AgentModelSelection } from "../../lib/generated/v3-contracts.ts";
import { parseStoredModelSelection } from "./channelModels.ts";

export const SESSION_MODEL_SELECTIONS_STORAGE_KEY = "eostage.agent.sessionModelSelections.v1";
export const LEGACY_MODEL_SELECTION_STORAGE_KEY = "eostage.agent.modelSelection";
export const GLOBAL_MODEL_SESSION_KEY = "__global__";

type SessionSelectionMap = Record<string, AgentModelSelection | null>;

function readStorageMap(): { map: SessionSelectionMap; migrated: boolean } {
  let raw: string | null = null;
  try {
    raw = window.localStorage.getItem(SESSION_MODEL_SELECTIONS_STORAGE_KEY);
  } catch {
    /* Storage is optional. */
  }
  let parsed: SessionSelectionMap = {};
  let migrated = false;
  if (raw) {
    try {
      const value = JSON.parse(raw) as unknown;
      if (value && typeof value === "object" && !Array.isArray(value)) {
        parsed = value as SessionSelectionMap;
      }
    } catch {
      parsed = {};
    }
  }
  if (Object.keys(parsed).length === 0) {
    // One-time migration: the previous single global key becomes the global
    // default so a fresh install keeps the user's last choice for new chats.
    // Until any conversation stores its own choice, existing conversations
    // also inherit it (they shared one selection before this change).
    try {
      const legacy = window.localStorage.getItem(LEGACY_MODEL_SELECTION_STORAGE_KEY);
      if (legacy) {
        parsed = { [GLOBAL_MODEL_SESSION_KEY]: parseStoredModelSelection(legacy) };
        migrated = true;
      }
    } catch {
      /* Storage is optional. */
    }
  }
  return { map: parsed, migrated };
}

function writeStorageMap(map: SessionSelectionMap): void {
  try {
    window.localStorage.setItem(
      SESSION_MODEL_SELECTIONS_STORAGE_KEY,
      JSON.stringify(map),
    );
  } catch {
    /* Storage is optional. */
  }
}

/** Read the persisted selection map (session id -> selection). */
export function loadSessionModelSelections(): SessionSelectionMap {
  return readStorageMap().map;
}

/**
 * Persist one conversation's selection. Only that conversation's entry is
 * written; the global default follows the latest choice so a brand-new
 * conversation still inherits what the user is currently using.
 *
 * Pass `{ updateGlobal: false }` when the write must stay scoped to that
 * conversation (e.g. sending from a saved or ephemeral floating session must
 * never replace the global draft default).
 */
export function saveSessionModelSelection(
  sessionId: string | null,
  selection: AgentModelSelection | null,
  options: { updateGlobal?: boolean } = {},
): void {
  const key = sessionId || GLOBAL_MODEL_SESSION_KEY;
  const { map } = readStorageMap();
  map[key] = selection;
  if (options.updateGlobal !== false) {
    map[GLOBAL_MODEL_SESSION_KEY] = selection;
  }
  writeStorageMap(map);
}

/**
 * Read one conversation's remembered selection. Only a brand-new conversation
 * (no session id) inherits the global default; an existing conversation
 * without its own entry falls back to the backend default (null), never to
 * another conversation's choice — except on the one-time legacy migration,
 * when all conversations still shared one selection.
 */
export function readSessionModelSelection(sessionId: string | null): AgentModelSelection | null {
  const { map, migrated } = readStorageMap();
  if (sessionId) {
    if (Object.prototype.hasOwnProperty.call(map, sessionId)) {
      return map[sessionId] ?? null;
    }
    if (migrated && Object.prototype.hasOwnProperty.call(map, GLOBAL_MODEL_SESSION_KEY)) {
      return map[GLOBAL_MODEL_SESSION_KEY] ?? null;
    }
    return null;
  }
  if (Object.prototype.hasOwnProperty.call(map, GLOBAL_MODEL_SESSION_KEY)) {
    return map[GLOBAL_MODEL_SESSION_KEY] ?? null;
  }
  return null;
}
