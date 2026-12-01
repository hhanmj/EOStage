import test from "node:test";
import assert from "node:assert/strict";
import React, { useState } from "react";
import { render, fireEvent, cleanup } from "@/test-utils/render-harness";

import { MapTimelineBar } from "./MapTimelineBar";
import type { MapTimelineItem } from "@/lib/mapTimelineLogic";

const waybackSample: MapTimelineItem[] = [
  {
    id: "10",
    waybackReleaseNum: "10",
    dateLabel: "2014-02-20",
    timestampMs: Date.UTC(2014, 1, 20),
    title: "2014-02 Release",
    subtitle: "2013-11-05",
    isChanged: true,
    isSelectedForDownload: false,
    canSwipe: true,
  },
  {
    id: "25",
    waybackReleaseNum: "25",
    dateLabel: "2019-06-15",
    timestampMs: Date.UTC(2019, 5, 15),
    title: "2019-06 Release",
    subtitle: "2019-04-02",
    isChanged: false,
    isSelectedForDownload: false,
    canSwipe: true,
  },
  {
    id: "50",
    waybackReleaseNum: "50",
    dateLabel: "2026-11-18",
    timestampMs: Date.UTC(2026, 10, 18),
    title: "2026-11 Release",
    isChanged: true,
    isSelectedForDownload: true,
    canSwipe: true,
  },
];

function RulerTimelineHarness({ items = waybackSample }: { items?: MapTimelineItem[] }) {
  const [activeId, setActiveId] = useState<string>("50");
  const [onlyChanged, setOnlyChanged] = useState(false);

  const visibleItems = onlyChanged ? items.filter((i) => i.isChanged) : items;

  return (
    <div className="relative h-80 w-[800px]">
      <MapTimelineBar
        waybackItems={visibleItems}
        activeWaybackId={activeId}
        onSelectWaybackId={setActiveId}
        onlyChanged={onlyChanged}
        changedCount={items.filter((i) => i.isChanged).length}
        onToggleOnlyChanged={() => setOnlyChanged((prev) => !prev)}
      />
      <div data-testid="harness-state">{`${activeId}|${onlyChanged ? "changed" : "all"}`}</div>
    </div>
  );
}

test("MapTimelineBar renders precision ruler header, year labels, steppers, and syncs tick/keyboard scrub", () => {
  const view = render(<RulerTimelineHarness />);
  try {
    assert.equal(view.getByTestId("map-timeline-active-date").textContent, "2026-11-18");
    assert.equal(view.getByTestId("map-timeline-position").textContent, "3 / 3");

    // Step backward one release (<)
    fireEvent.click(view.getByTestId("map-timeline-prev"));
    assert.equal(view.getByTestId("map-timeline-active-date").textContent, "2019-06-15");
    assert.equal(view.getByTestId("map-timeline-position").textContent, "2 / 3");

    // Jump to earliest release («) and verify boundary disable
    fireEvent.click(view.getByTestId("map-timeline-first"));
    assert.equal(view.getByTestId("map-timeline-active-date").textContent, "2014-02-20");
    assert.equal((view.getByTestId("map-timeline-first") as HTMLButtonElement).disabled, true);
    assert.equal((view.getByTestId("map-timeline-prev") as HTMLButtonElement).disabled, true);

    // Jump to latest release (») and verify boundary disable
    fireEvent.click(view.getByTestId("map-timeline-last"));
    assert.equal(view.getByTestId("map-timeline-active-date").textContent, "2026-11-18");
    assert.equal((view.getByTestId("map-timeline-last") as HTMLButtonElement).disabled, true);
    assert.equal((view.getByTestId("map-timeline-next") as HTMLButtonElement).disabled, true);

    // Click specific ruler tick (#10)
    fireEvent.click(view.getByTestId("map-timeline-tick-10"));
    assert.equal(view.getByTestId("map-timeline-active-date").textContent, "2014-02-20");

    // Keyboard navigation on ruler slider
    const ruler = view.getByTestId("map-timeline-ruler");
    fireEvent.keyDown(ruler, { key: "ArrowRight" });
    assert.equal(view.getByTestId("map-timeline-active-date").textContent, "2019-06-15");
    fireEvent.keyDown(ruler, { key: "End" });
    assert.equal(view.getByTestId("map-timeline-active-date").textContent, "2026-11-18");
    fireEvent.keyDown(ruler, { key: "Home" });
    assert.equal(view.getByTestId("map-timeline-active-date").textContent, "2014-02-20");

    // Local-changed toggle filters timeline items cleanly
    fireEvent.click(view.getByTestId("map-timeline-only-changed"));
    assert.equal(view.getByTestId("map-timeline-position").textContent, "1 / 2");

    // Opaque surface styling & zero legacy swipe/autoplay clutter
    const bar = view.getByTestId("map-timeline-bar");
    assert.ok(bar.className.includes("bg-sp-surface"));
    assert.ok(view.queryByTestId("map-timeline-play") === null);
    assert.ok(view.queryByTestId("map-timeline-pin-ref") === null);
    assert.ok(view.queryByTestId("map-timeline-swipe-left") === null);
  } finally {
    cleanup();
  }
});

test("MapTimelineBar hides cleanly when fewer than 2 releases exist", () => {
  const view = render(<RulerTimelineHarness items={[waybackSample[0]!]} />);
  try {
    assert.ok(view.queryByTestId("map-timeline-bar") === null);
  } finally {
    cleanup();
  }
});
