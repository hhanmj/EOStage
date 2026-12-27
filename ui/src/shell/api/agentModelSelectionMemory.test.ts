import "../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test from "node:test";
import {
  GLOBAL_MODEL_SESSION_KEY,
  SESSION_MODEL_SELECTIONS_STORAGE_KEY,
  loadSessionModelSelections,
  readSessionModelSelection,
  saveSessionModelSelection,
} from "./agentModelSelectionMemory.ts";

const selectionA = { channel_id: "chan-a", model_id: "model-a" } as const;
const selectionB = { channel_id: "chan-b", model_id: "model-b" } as const;

test.afterEach(() => {
  window.localStorage.clear();
});

test("saving a session selection never overwrites another conversation", () => {
  saveSessionModelSelection("session-1", { ...selectionA, reasoning_level: null });
  saveSessionModelSelection("session-2", { ...selectionB, reasoning_level: null });

  assert.deepEqual(readSessionModelSelection("session-1"), { ...selectionA, reasoning_level: null });
  assert.deepEqual(readSessionModelSelection("session-2"), { ...selectionB, reasoning_level: null });
  assert.deepEqual(readSessionModelSelection("session-3"), null);
});

test("only a new conversation inherits the global default; existing conversations keep their own entry", () => {
  saveSessionModelSelection("session-1", { ...selectionA, reasoning_level: null });
  saveSessionModelSelection(null, { ...selectionB, reasoning_level: null });

  assert.deepEqual(readSessionModelSelection(null), { ...selectionB, reasoning_level: null });
  assert.deepEqual(readSessionModelSelection("session-2"), null);
});

test("changing the current conversation keeps the global default for new conversations", () => {
  saveSessionModelSelection(null, { ...selectionA, reasoning_level: null });
  saveSessionModelSelection("session-1", { ...selectionB, reasoning_level: null });

  assert.deepEqual(readSessionModelSelection("session-1"), { ...selectionB, reasoning_level: null });
  assert.deepEqual(readSessionModelSelection("session-2"), null);
  assert.deepEqual(readSessionModelSelection(null), { ...selectionB, reasoning_level: null });
});

test("updateGlobal: false writes only that conversation and keeps the global draft default", () => {
  saveSessionModelSelection(null, { ...selectionB, reasoning_level: null });
  saveSessionModelSelection("session-1", { ...selectionA, reasoning_level: null }, { updateGlobal: false });

  assert.deepEqual(readSessionModelSelection("session-1"), { ...selectionA, reasoning_level: null });
  assert.deepEqual(readSessionModelSelection(null), { ...selectionB, reasoning_level: null });
  assert.deepEqual(readSessionModelSelection("session-2"), null);
});

test("selections survive an app restart through persisted storage", () => {
  saveSessionModelSelection("session-1", { ...selectionA, reasoning_level: null });
  saveSessionModelSelection("session-2", { ...selectionB, reasoning_level: null });

  const persisted = window.localStorage.getItem(SESSION_MODEL_SELECTIONS_STORAGE_KEY);
  assert.ok(persisted);

  window.localStorage.clear();
  window.localStorage.setItem(SESSION_MODEL_SELECTIONS_STORAGE_KEY, persisted);

  assert.deepEqual(readSessionModelSelection("session-1"), { ...selectionA, reasoning_level: null });
  assert.deepEqual(readSessionModelSelection("session-2"), { ...selectionB, reasoning_level: null });
});

test("the legacy single-key storage seeds the global default once", () => {
  window.localStorage.setItem(
    "eostage.agent.modelSelection",
    JSON.stringify({ ...selectionA, reasoning_level: null }),
  );

  // The one-time legacy migration lets every existing conversation inherit
  // the previous single selection until one of them stores its own choice.
  assert.deepEqual(readSessionModelSelection("session-1"), { ...selectionA, reasoning_level: null });
  assert.deepEqual(readSessionModelSelection(null), { ...selectionA, reasoning_level: null });

  saveSessionModelSelection("session-1", { ...selectionB, reasoning_level: null });
  assert.deepEqual(readSessionModelSelection("session-1"), { ...selectionB, reasoning_level: null });
  assert.deepEqual(readSessionModelSelection(null), { ...selectionB, reasoning_level: null });
});

test("corrupted storage degrades to no selection without throwing", () => {
  window.localStorage.setItem(SESSION_MODEL_SELECTIONS_STORAGE_KEY, "{not json");
  assert.deepEqual(readSessionModelSelection("session-1"), null);
  assert.deepEqual(loadSessionModelSelections(), {});
});
