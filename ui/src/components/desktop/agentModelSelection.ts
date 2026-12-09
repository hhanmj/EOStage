import type { AgentModelSelection } from "@/lib/generated/v3-contracts";
import { parseStoredModelSelection } from "@/shell/api/channelModels";

const STORAGE_KEY = "eostage.agent.modelSelection";
const GLOBAL_SESSION = "__global__";
const MODEL_SELECTION_SYNC_EVENT = "eostage:agent-model-selection-sync";

const sessionSelections: Record<string, AgentModelSelection | null> = {};

export const AGENT_MODEL_SELECTION_STORAGE_KEY = STORAGE_KEY;
export const AGENT_MODEL_SELECTION_SYNC_EVENT = MODEL_SELECTION_SYNC_EVENT;
export const AGENT_MODEL_GLOBAL_SESSION = GLOBAL_SESSION;

function readGlobalSelection(): AgentModelSelection | null {
  try {
    if (typeof window !== "undefined") {
      return parseStoredModelSelection(window.localStorage.getItem(STORAGE_KEY));
    }
  } catch {
    /* Storage is optional. */
  }
  return Object.prototype.hasOwnProperty.call(sessionSelections, GLOBAL_SESSION)
    ? sessionSelections[GLOBAL_SESSION]
    : null;
}

/**
 * Read the owning selection for a session. Active sessions never inherit the
 * global default; only a draft (null session) reads the persisted global choice.
 * `undefined` means the session has no explicit selection yet.
 */
export function getAgentModelSelection(
  sessionId: string | null,
): AgentModelSelection | null | undefined {
  if (!sessionId) return readGlobalSelection();
  return Object.prototype.hasOwnProperty.call(sessionSelections, sessionId)
    ? sessionSelections[sessionId]
    : undefined;
}

export function setAgentModelSelection(
  sessionId: string | null,
  selection: AgentModelSelection | null,
  options: { broadcast?: boolean; persist?: boolean; updateGlobal?: boolean } = {},
): void {
  const key = sessionId || GLOBAL_SESSION;
  const updateGlobal = options.updateGlobal !== false;
  sessionSelections[key] = selection;
  if (updateGlobal) sessionSelections[GLOBAL_SESSION] = selection;
  if (
    options.persist !== false &&
    updateGlobal &&
    typeof window !== "undefined"
  ) {
    try {
      if (selection) window.localStorage.setItem(STORAGE_KEY, JSON.stringify(selection));
      else window.localStorage.removeItem(STORAGE_KEY);
    } catch {
      /* Storage is optional. */
    }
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
