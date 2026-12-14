import assert from "node:assert/strict";
import test from "node:test";
import type { AgentChannelView } from "../../lib/generated/v3-contracts.ts";
import {
  resolveModelSelection,
  resolveSelectionHealth,
} from "./channelModels.ts";

const officialLoggedOut: AgentChannelView = {
  id: "eostage-official",
  protocol: "chat_completions",
  base_url: "https://api.eostage.org/eostage/v1",
  model: "paid-model",
  models: [
    { id: "paid-model", input_types: ["text"], reasoning_levels: [], is_free: false },
    { id: "free-model", input_types: ["text"], reasoning_levels: [], is_free: true },
  ],
  key_ready: false,
  is_default: true,
};

const officialLoggedIn: AgentChannelView = {
  ...officialLoggedOut,
  key_ready: true,
};

const customChannel: AgentChannelView = {
  id: "custom-provider",
  protocol: "chat_completions",
  base_url: "https://provider.example.invalid/v1",
  model: "custom-model",
  models: [
    {
      id: "custom-model",
      input_types: ["text"],
      reasoning_levels: [{ level: "low", value: "low" }],
    },
  ],
  key_ready: true,
  is_default: false,
};

const paid = { channel_id: "eostage-official", model_id: "paid-model" } as const;
const free = { channel_id: "eostage-official", model_id: "free-model" } as const;
const custom = { channel_id: "custom-provider", model_id: "custom-model" } as const;

test("a valid remembered selection stays valid and is sent unchanged", () => {
  const health = resolveSelectionHealth([officialLoggedOut, customChannel], {
    channel_id: "custom-provider",
    model_id: "custom-model",
  });
  assert.equal(health.status, "valid");
  assert.deepEqual(health.selection, custom);
  assert.equal(health.staleIdentity, null);
});

test("a logged-out paid remembered model is stale, never silently coerced", () => {
  const health = resolveSelectionHealth([officialLoggedOut], {
    channel_id: "eostage-official",
    model_id: "paid-model",
  });
  assert.equal(health.status, "stale");
  assert.equal(health.selection, null);
  assert.deepEqual(health.staleIdentity, paid);
});

test("a free remembered model stays usable while logged out", () => {
  const health = resolveSelectionHealth([officialLoggedOut], {
    channel_id: "eostage-official",
    model_id: "free-model",
  });
  assert.equal(health.status, "valid");
  assert.deepEqual(health.selection, free);
});

test("a removed model is stale and keeps its identity for recovery", () => {
  const health = resolveSelectionHealth([officialLoggedIn], {
    channel_id: "eostage-official",
    model_id: "removed-model",
  });
  assert.equal(health.status, "stale");
  assert.deepEqual(health.staleIdentity, {
    channel_id: "eostage-official",
    model_id: "removed-model",
  });
});

test("a removed provider is stale and keeps its identity for recovery", () => {
  const health = resolveSelectionHealth([officialLoggedIn], {
    channel_id: "gone-provider",
    model_id: "some-model",
  });
  assert.equal(health.status, "stale");
  assert.deepEqual(health.staleIdentity, {
    channel_id: "gone-provider",
    model_id: "some-model",
  });
});

test("a disabled provider is stale instead of silently switching models", () => {
  const channels = [customChannel, { ...officialLoggedIn, id: "disabled-provider" }];
  const health = resolveSelectionHealth(channels, {
    channel_id: "disabled-provider",
    model_id: "custom-model",
  });
  assert.equal(health.status, "stale");
  assert.equal(health.selection, null);
});

test("an unsupported reasoning level is sanitized instead of blocking the model", () => {
  const health = resolveSelectionHealth([customChannel], {
    channel_id: "custom-provider",
    model_id: "custom-model",
    reasoning_level: "ultra",
  });
  assert.equal(health.status, "valid");
  assert.deepEqual(health.selection, { channel_id: "custom-provider", model_id: "custom-model" });
});

test("no selection uses the guest free default, preferring vision models for image turns", () => {
  const channels = [{
    ...officialLoggedOut,
    models: [
      { id: "free-text", input_types: ["text"], reasoning_levels: [], is_free: true },
      { id: "free-vision", input_types: ["text", "image"], reasoning_levels: [], is_free: true },
    ],
  }];
  assert.deepEqual(
    resolveSelectionHealth(channels, null).selection,
    { channel_id: "eostage-official", model_id: "free-text" },
  );
  assert.deepEqual(
    resolveSelectionHealth(channels, null, { preferVision: true }).selection,
    { channel_id: "eostage-official", model_id: "free-vision" },
  );
});

test("an empty guest free catalog resolves to no model instead of a fake default", () => {
  const channels = [{
    ...officialLoggedOut,
    models: [{ id: "paid-model", input_types: ["text"], reasoning_levels: [], is_free: false }],
  }];
  const health = resolveSelectionHealth(channels, null);
  assert.equal(health.status, "none");
  assert.equal(health.selection, null);
});

test("a text-only free selection switches to the vision model only for image turns", () => {
  const channels = [{
    ...officialLoggedOut,
    models: [
      { id: "free-text", input_types: ["text"], reasoning_levels: [], is_free: true },
      { id: "free-vision", input_types: ["text", "image"], reasoning_levels: [], is_free: true },
    ],
  }];
  const health = resolveSelectionHealth(channels, {
    channel_id: "eostage-official",
    model_id: "free-text",
  }, { preferVision: true });
  assert.equal(health.status, "valid");
  assert.deepEqual(health.selection, { channel_id: "eostage-official", model_id: "free-vision" });
});

test("an image turn with no vision-capable free model is stale, not silently downgraded", () => {
  const channels = [{
    ...officialLoggedOut,
    models: [
      { id: "paid-model", input_types: ["text", "image"], reasoning_levels: [], is_free: false },
      { id: "free-text", input_types: ["text"], reasoning_levels: [], is_free: true },
    ],
  }];
  const health = resolveSelectionHealth(channels, {
    channel_id: "eostage-official",
    model_id: "free-text",
  }, { preferVision: true });
  assert.equal(health.status, "stale");
  assert.deepEqual(health.staleIdentity, {
    channel_id: "eostage-official",
    model_id: "free-text",
  });
});

test("resolveModelSelection remains the strict validator behind health resolution", () => {
  assert.deepEqual(
    resolveModelSelection([officialLoggedOut], { channel_id: "eostage-official", model_id: "free-model" }),
    { channel_id: "eostage-official", model_id: "free-model" },
  );
  assert.equal(
    resolveModelSelection([officialLoggedOut], { channel_id: "eostage-official", model_id: "paid-model" }),
    null,
  );
});
