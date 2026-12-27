import type { AgentModelSelection } from "@/lib/generated/v3-contracts";
import {
  GLOBAL_MODEL_SESSION_KEY,
  SESSION_MODEL_SELECTIONS_STORAGE_KEY,
  readSessionModelSelection,
  saveSessionModelSelection,
} from "@/shell/api/agentModelSelectionMemory";

const STORAGE_KEY = SESSION_MODEL_SELECTIONS_STORAGE_KEY;
const GLOBAL_SESSION = GLOBAL_MODEL_SESSION_KEY;
const MODEL_SELECTION_SYNC_EVENT = "eostage:agent-model-selection-sync";

export const AGENT_MODEL_SELECTION_STORAGE_KEY = STORAGE_KEY;
export const AGENT_MODEL_SELECTION_SYNC_EVENT = MODEL_SELECTION_SYNC_EVENT;
export const AGENT_MODEL_GLOBAL_SESSION = GLOBAL_SESSION;

export function getAgentModelSelection(
  sessionId: string | null,
): AgentModelSelection | null | undefined {
  return readSessionModelSelection(sessionId);
}

export function setAgentModelSelection(
  sessionId: string | null,
  selection: AgentModelSelection | null,
  options: { broadcast?: boolean; persist?: boolean; updateGlobal?: boolean } = {},
): void {
  const key = sessionId || GLOBAL_SESSION;
  const updateGlobal = options.updateGlobal !== false;
  if (options.persist !== false) {
    saveSessionModelSelection(sessionId, selection, { updateGlobal });
  }
  if (options.broadcast === false || typeof window === "undefined") return;
  window.dispatchEvent(
    new window.CustomEvent(MODEL_SELECTION_SYNC_EVENT, {
      detail: { sessionKey: key, selection, updateGlobal },
    }),
  );
}

/** Synchronize a per-session or global selection from an external model switch. */
export function syncAgentModelSelection(
  sessionId: string | null,
  selection: AgentModelSelection | null,
): void {
  setAgentModelSelection(sessionId, selection);
}
