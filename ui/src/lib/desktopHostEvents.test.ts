import assert from "node:assert/strict";
import test from "node:test";

import {
  readDesktopHostEventSubscriptionFailures,
  resetDesktopHostEventSubscriptionFailures,
  subscribeDesktopHostEvent,
  type DesktopHostEventSubscriptionFailure,
} from "./desktopHostEvents.ts";

type Listener = (ev: Event) => void;

interface FakeWindow {
  addEventListener: (type: string, fn: Listener) => void;
  removeEventListener: (type: string, fn: Listener) => void;
  dispatch: (type: string, detail: unknown) => void;
  listenerCount: (type: string) => number;
  [key: string]: unknown;
}

function installFakeWindow(internals: Record<string, unknown> | null): FakeWindow {
  const listeners = new Map<string, Set<Listener>>();
  const win: FakeWindow = {
    addEventListener: (type, fn) => {
      const bucket = listeners.get(type) ?? new Set<Listener>();
      bucket.add(fn);
      listeners.set(type, bucket);
    },
    removeEventListener: (type, fn) => {
      listeners.get(type)?.delete(fn);
    },
    dispatch: (type, detail) => {
      for (const fn of listeners.get(type) ?? []) {
        fn({ type, detail } as unknown as Event);
      }
    },
    listenerCount: (type) => listeners.get(type)?.size ?? 0,
  };
  if (internals) win.__TAURI_INTERNALS__ = internals;
  // Real Tauri hosts pair the callback registry with the event plugin's unregister hook.
  win.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  (globalThis as unknown as Record<string, unknown>).window = win;
  return win;
}

function removeFakeWindow(): void {
  delete (globalThis as unknown as Record<string, unknown>).window;
}

function captureConsoleError(): { calls: unknown[][]; restore: () => void } {
  const original = console.error;
  const calls: unknown[][] = [];
  console.error = (...args: unknown[]) => {
    calls.push(args);
  };
  return {
    calls,
    restore: () => {
      console.error = original;
    },
  };
}

// Let the `listen`/`unlisten` promise chains settle without real timers.
async function flushMicrotasks(rounds = 2): Promise<void> {
  for (let i = 0; i < rounds; i += 1) {
    await Promise.resolve();
    await new Promise<void>((resolve) => setImmediate(resolve));
  }
}

test("a rejected native host event subscription is reported instead of silently swallowed", async () => {
  resetDesktopHostEventSubscriptionFailures();
  const captured = captureConsoleError();
  try {
    installFakeWindow({
      transformCallback: () => 7,
      invoke: async (cmd: string) => {
        throw new Error(`denied: ${cmd}`);
      },
    });
    const failures: DesktopHostEventSubscriptionFailure[] = [];
    const unsubscribe = subscribeDesktopHostEvent(
      "app-update:download-progress",
      () => {},
      { onError: (failure) => failures.push(failure) }
    );
    await flushMicrotasks();

    assert.equal(captured.calls.length, 1, "listen rejection must log exactly one diagnostic");
    const [message] = captured.calls[0] as [string, unknown];
    assert.match(message, /failed to listen host event "app-update:download-progress"/);
    assert.match(message, /denied: plugin:event\|listen/);

    assert.equal(readDesktopHostEventSubscriptionFailures("app-update:download-progress"), 1);
    assert.equal(readDesktopHostEventSubscriptionFailures(), 1);
    assert.equal(failures.length, 1);
    assert.equal(failures[0].stage, "listen");
    assert.equal(failures[0].eventName, "app-update:download-progress");
    assert.match(failures[0].message, /denied: plugin:event\|listen/);

    unsubscribe();
    // The DOM bridge is still torn down even when the native subscription failed.
    assert.equal(
      (globalThis as unknown as { window: FakeWindow }).window.listenerCount(
        "eostage-host:app-update:download-progress"
      ),
      0
    );
  } finally {
    captured.restore();
    removeFakeWindow();
  }
});

test("a failing native unlisten during teardown is reported with the event name", async () => {
  resetDesktopHostEventSubscriptionFailures();
  const captured = captureConsoleError();
  try {
    installFakeWindow({
      transformCallback: () => 3,
      invoke: async (cmd: string) => {
        if (cmd === "plugin:event|listen") return 11;
        throw new Error("unlisten denied");
      },
    });
    const failures: DesktopHostEventSubscriptionFailure[] = [];
    const unsubscribe = subscribeDesktopHostEvent("agent:live-delta", () => {}, {
      onError: (failure) => failures.push(failure),
    });
    await flushMicrotasks();

    unsubscribe();
    await flushMicrotasks();

    assert.equal(captured.calls.length, 1);
    const [message] = captured.calls[0] as [string, unknown];
    assert.match(message, /failed to unlisten host event "agent:live-delta"/);
    assert.match(message, /unlisten denied/);
    assert.equal(failures.length, 1);
    assert.equal(failures[0].stage, "unlisten");
    assert.equal(readDesktopHostEventSubscriptionFailures("agent:live-delta"), 1);
  } finally {
    captured.restore();
    removeFakeWindow();
  }
});

test("minimal invoke-only JSDOM stubs keep using the DOM bridge without reporting false failures", async () => {
  resetDesktopHostEventSubscriptionFailures();
  const captured = captureConsoleError();
  try {
    // Matches the partial `{ invoke }` stubs used by several interaction tests.
    const win = installFakeWindow({ invoke: async () => null });
    const received: unknown[] = [];
    const unsubscribe = subscribeDesktopHostEvent<{ value: number }>(
      "workbench:file-drop",
      (payload) => received.push(payload)
    );
    await flushMicrotasks();

    assert.equal(captured.calls.length, 0, "an incomplete stub must not log subscription errors");
    assert.equal(readDesktopHostEventSubscriptionFailures(), 0);

    win.dispatch("eostage-host:workbench:file-drop", { value: 5 });
    assert.deepEqual(received, [{ value: 5 }]);

    unsubscribe();
    assert.equal(win.listenerCount("eostage-host:workbench:file-drop"), 0);
  } finally {
    captured.restore();
    removeFakeWindow();
  }
});

test("a healthy native subscription delivers payloads and unlistens cleanly", async () => {
  resetDesktopHostEventSubscriptionFailures();
  const captured = captureConsoleError();
  try {
    const callbacks = new Map<number, (event: unknown) => void>();
    const invocations: string[] = [];
    installFakeWindow({
      transformCallback: (cb: (event: unknown) => void) => {
        const id = callbacks.size + 1;
        callbacks.set(id, cb);
        return id;
      },
      invoke: async (cmd: string) => {
        invocations.push(cmd);
        return 1;
      },
    });
    const received: unknown[] = [];
    const unsubscribe = subscribeDesktopHostEvent<{ ok: boolean }>(
      "nisar:subset-mosaic-done",
      (payload) => received.push(payload)
    );
    await flushMicrotasks();

    assert.deepEqual(invocations, ["plugin:event|listen"]);
    for (const cb of callbacks.values()) {
      cb({ event: "nisar:subset-mosaic-done", id: 1, payload: { ok: true } });
    }
    assert.deepEqual(received, [{ ok: true }]);

    unsubscribe();
    await flushMicrotasks();
    assert.equal(captured.calls.length, 0);
    assert.equal(readDesktopHostEventSubscriptionFailures(), 0);
  } finally {
    captured.restore();
    removeFakeWindow();
  }
});