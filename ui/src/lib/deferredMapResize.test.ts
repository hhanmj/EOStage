import assert from "node:assert/strict";
import test from "node:test";
import { createDeferredMapResizeScheduler } from "./deferredMapResize.ts";

function fakeClock() {
  let now = 0;
  let nextId = 1;
  const timers = new Map<number, { at: number; callback: () => void }>();
  return {
    setTimeout(callback: () => void, delay: number) {
      const id = nextId++;
      timers.set(id, { at: now + delay, callback });
      return id;
    },
    clearTimeout(id: unknown) { timers.delete(id as number); },
    advance(ms: number) {
      const target = now + ms;
      while (true) {
        const due = [...timers.entries()].filter(([, timer]) => timer.at <= target).sort((a, b) => a[1].at - b[1].at)[0];
        if (!due) break;
        timers.delete(due[0]);
        now = due[1].at;
        due[1].callback();
      }
      now = target;
    },
  };
}

test("rapid map resize notifications coalesce into one framebuffer resize after settle", () => {
  const clock = fakeClock();
  let resizes = 0;
  const scheduler = createDeferredMapResizeScheduler(() => { resizes += 1; }, clock);
  for (let index = 0; index < 30; index += 1) scheduler.request();
  assert.equal(resizes, 0);
  clock.advance(149);
  assert.equal(resizes, 0);
  clock.advance(1);
  assert.equal(resizes, 1);
  scheduler.request();
  scheduler.flush();
  assert.equal(resizes, 2);
  scheduler.cancel();
});

test("splitter drag suspends resizing and release flushes the final container size once", () => {
  const clock = fakeClock();
  let resizes = 0;
  const scheduler = createDeferredMapResizeScheduler(() => { resizes += 1; }, clock);
  scheduler.setSuspended(true);
  for (let index = 0; index < 20; index += 1) scheduler.request();
  clock.advance(500);
  assert.equal(resizes, 0);
  scheduler.setSuspended(false);
  assert.equal(resizes, 1);
  clock.advance(500);
  assert.equal(resizes, 1);
});

test("entering suspension cancels an already-armed debounce timer and defers resize until resume", () => {
  const clock = fakeClock();
  let resizes = 0;
  const scheduler = createDeferredMapResizeScheduler(() => { resizes += 1; }, clock);
  scheduler.request();
  clock.advance(100);
  assert.equal(resizes, 0);
  scheduler.setSuspended(true);
  clock.advance(500);
  assert.equal(resizes, 0, "armed timer must not fire while suspended");
  scheduler.setSuspended(false);
  assert.equal(resizes, 1, "deferred resize flushes once suspension ends");
  clock.advance(500);
  assert.equal(resizes, 1);
});

test("flush respects active suspension and defers until suspension ends", () => {
  const clock = fakeClock();
  let resizes = 0;
  const scheduler = createDeferredMapResizeScheduler(() => { resizes += 1; }, clock);
  scheduler.setSuspended(true);
  scheduler.request();
  scheduler.flush();
  assert.equal(resizes, 0, "flush must not fire while suspended");
  clock.advance(500);
  assert.equal(resizes, 0);
  scheduler.setSuspended(false);
  assert.equal(resizes, 1, "pending resize flushes when suspension lifts");
});

test("rapid suspend/resume transitions avoid duplicate or spurious resizes", () => {
  const clock = fakeClock();
  let resizes = 0;
  const scheduler = createDeferredMapResizeScheduler(() => { resizes += 1; }, clock);

  // Suspend/resume with no pending resize must not fire
  scheduler.setSuspended(true);
  scheduler.setSuspended(false);
  assert.equal(resizes, 0);

  // Armed request -> suspend -> flush -> request -> resume -> rapid toggle
  scheduler.request();
  scheduler.setSuspended(true);
  scheduler.flush();
  scheduler.request();
  clock.advance(300);
  assert.equal(resizes, 0);
  scheduler.setSuspended(false);
  assert.equal(resizes, 1);
  scheduler.setSuspended(true);
  scheduler.setSuspended(false);
  clock.advance(300);
  assert.equal(resizes, 1);
});
