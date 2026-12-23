import assert from "node:assert/strict";
import test from "node:test";
import {
  buildVirtualOffsets,
  computeScrollTopForIndex,
  computeVirtualRange,
} from "./useVirtualList.ts";
import {
  getActiveSecondTickerCount,
  getActiveSecondTickerSubscriberCount,
  subscribeSecondTicker,
} from "./sharedSecondTicker.ts";
import { createSceneHoverStore } from "./sceneHoverStore.ts";

test("useVirtualList pure helpers: 1,500 flat scenes compute bounded visible range in O(log N)", () => {
  const count = 1_500;
  const offsets = buildVirtualOffsets(count, () => 96, 0);
  assert.equal(offsets.length, count + 1);
  assert.equal(offsets[count], 1_500 * 96);

  // Initial viewport (600px) with overscan 6
  const topRange = computeVirtualRange(offsets, count, 0, 600, 6);
  assert.equal(topRange.startIndex, 0);
  assert.ok(topRange.endIndex <= 15, `expected bounded top range, got ${topRange.endIndex}`);

  // Deep scroll to middle (scene ~750)
  const midScroll = 750 * 96;
  const midRange = computeVirtualRange(offsets, count, midScroll, 600, 6);
  assert.ok(midRange.startIndex <= 744 && midRange.startIndex >= 740);
  assert.ok(midRange.endIndex - midRange.startIndex + 1 <= 22);
});

test("useVirtualList pure helpers: variable-height grouped headers + scrollToIndex alignments", () => {
  // 10 groups, each with 1 header (36px) + 10 scenes (96px) = 110 rows
  const isHeader = (i: number) => i % 11 === 0;
  const offsets = buildVirtualOffsets(110, (i) => (isHeader(i) ? 36 : 96), 0);
  const groupHeight = 36 + 10 * 96;
  assert.equal(offsets[11], groupHeight);
  assert.equal(offsets[110], 10 * groupHeight);

  // Scroll to row 55 (start of group 5) with "start" alignment
  const startTop = computeScrollTopForIndex(offsets, 110, 55, 0, 600, "start");
  assert.equal(startTop, 5 * groupHeight);

  // "auto" alignment does not scroll if target item is already inside viewport
  const unchangedTop = computeScrollTopForIndex(offsets, 110, 2, 0, 600, "auto");
  assert.equal(unchangedTop, 0);

  // "auto" alignment scrolls down when target item is below viewport
  const scrolledDown = computeScrollTopForIndex(offsets, 110, 60, 0, 600, "auto");
  assert.ok(scrolledDown > 0);
  const rangeAfterScroll = computeVirtualRange(offsets, 110, scrolledDown, 600, 2);
  assert.ok(
    60 >= rangeAfterScroll.startIndex && 60 <= rangeAfterScroll.endIndex,
    `expected index 60 in [${rangeAfterScroll.startIndex}, ${rangeAfterScroll.endIndex}]`,
  );
});

test("sharedSecondTicker: shares at most 1 interval across many subscribers and stops cleanly at 0", () => {
  assert.equal(getActiveSecondTickerCount(), 0);
  assert.equal(getActiveSecondTickerSubscriberCount(), 0);

  const unsubs: Array<() => void> = [];
  for (let i = 0; i < 50; i += 1) {
    unsubs.push(subscribeSecondTicker(() => {}));
  }
  assert.equal(getActiveSecondTickerSubscriberCount(), 50);
  assert.equal(getActiveSecondTickerCount(), 1);

  for (const unsub of unsubs) {
    unsub();
  }
  assert.equal(getActiveSecondTickerSubscriberCount(), 0);
  assert.equal(getActiveSecondTickerCount(), 0);
});

test("sceneHoverStore: deduplicates identical hover IDs and cleans up subscribers", () => {
  const store = createSceneHoverStore();
  assert.equal(store.getSnapshot(), null);

  let notifications = 0;
  const unsub = store.subscribe(() => {
    notifications += 1;
  });
  assert.equal(store.getSubscriberCount(), 1);

  store.setHoveredSceneId("scene-001");
  assert.equal(store.getSnapshot(), "scene-001");
  assert.equal(notifications, 1);

  // Setting the exact same ID is a no-op
  store.setHoveredSceneId("scene-001");
  assert.equal(notifications, 1);

  store.setHoveredSceneId("scene-002");
  assert.equal(store.getSnapshot(), "scene-002");
  assert.equal(notifications, 2);

  store.setHoveredSceneId(null);
  assert.equal(store.getSnapshot(), null);
  assert.equal(notifications, 3);

  unsub();
  assert.equal(store.getSubscriberCount(), 0);
});
