import test from "node:test";
import assert from "node:assert/strict";
import {
  defaultRecentDateRange,
  resolveDateWindowOnResourceSwitch,
} from "./resourceSwitchDateWindow.ts";

const FALLBACK_MODERN = { start: "2026-09-04", end: "2026-12-04" };

test("modern -> modern preserves custom user date range unchanged", () => {
  const res = resolveDateWindowOnResourceSwitch({
    prevResourceId: "science.sentinel-1.standard.v1",
    nextResourceId: "science.isro.eos04.sm.v1",
    current: { start: "2025-05-01", end: "2025-09-30" },
    savedPreHistorical: null,
    fallbackModern: FALLBACK_MODERN,
  });
  assert.equal(res.changed, false);
  assert.deepEqual(res.next, { start: "2025-05-01", end: "2025-09-30" });
  assert.equal(res.nextSavedPreHistorical, null);
});

test("modern -> IRS-1A saves modern window and switches to 1989 archive window", () => {
  const res = resolveDateWindowOnResourceSwitch({
    prevResourceId: "science.isro.resourcesat.liss4.v1",
    nextResourceId: "science.isro.irs1a.liss.v1",
    current: { start: "2026-09-04", end: "2026-12-04" },
    savedPreHistorical: null,
    fallbackModern: FALLBACK_MODERN,
  });
  assert.equal(res.changed, true);
  assert.deepEqual(res.next, { start: "1989-01-01", end: "1989-12-31" });
  assert.deepEqual(res.nextSavedPreHistorical, {
    start: "2026-09-04",
    end: "2026-12-04",
  });
});

test("IRS-1A -> EOS-04 SM restores saved modern window instead of leaking 1989 dates", () => {
  const res = resolveDateWindowOnResourceSwitch({
    prevResourceId: "science.isro.irs1a.liss.v1",
    nextResourceId: "science.isro.eos04.sm.v1",
    current: { start: "1989-01-01", end: "1989-12-31" },
    savedPreHistorical: { start: "2026-09-04", end: "2026-12-04" },
    fallbackModern: FALLBACK_MODERN,
  });
  assert.equal(res.changed, true);
  assert.deepEqual(res.next, { start: "2026-09-04", end: "2026-12-04" });
  assert.equal(res.nextSavedPreHistorical, null);
});

test("modern -> IRS-1A -> Declass -> modern preserves original modern window across double switch", () => {
  const step1 = resolveDateWindowOnResourceSwitch({
    prevResourceId: "science.sentinel-1.standard.v1",
    nextResourceId: "science.isro.irs1a.liss.v1",
    current: { start: "2026-01-15", end: "2026-06-15" },
    savedPreHistorical: null,
    fallbackModern: FALLBACK_MODERN,
  });
  const step2 = resolveDateWindowOnResourceSwitch({
    prevResourceId: "science.isro.irs1a.liss.v1",
    nextResourceId: "science.usgs.declass.v1",
    current: step1.next,
    savedPreHistorical: step1.nextSavedPreHistorical,
    fallbackModern: FALLBACK_MODERN,
  });
  assert.deepEqual(step2.next, { start: "1960-01-01", end: "1984-12-31" });
  assert.deepEqual(step2.nextSavedPreHistorical, {
    start: "2026-01-15",
    end: "2026-06-15",
  });

  const step3 = resolveDateWindowOnResourceSwitch({
    prevResourceId: "science.usgs.declass.v1",
    nextResourceId: "science.opera.rtc-s1.v1",
    current: step2.next,
    savedPreHistorical: step2.nextSavedPreHistorical,
    fallbackModern: FALLBACK_MODERN,
  });
  assert.equal(step3.changed, true);
  assert.deepEqual(step3.next, { start: "2026-01-15", end: "2026-06-15" });
  assert.equal(step3.nextSavedPreHistorical, null);
});

test("leaving IRS-1A with null savedPreHistorical falls back to modern window", () => {
  const res = resolveDateWindowOnResourceSwitch({
    prevResourceId: "science.isro.irs1a.liss.v1",
    nextResourceId: "science.isro.eos04.sm.v1",
    current: { start: "1989-01-01", end: "1989-12-31" },
    savedPreHistorical: null,
    fallbackModern: FALLBACK_MODERN,
  });
  assert.equal(res.changed, true);
  assert.deepEqual(res.next, FALLBACK_MODERN);
  assert.equal(res.nextSavedPreHistorical, null);
});

test("modern -> WHU CLCD clamps out-of-range dates cleanly while preserving in-range dates", () => {
  const clamped = resolveDateWindowOnResourceSwitch({
    prevResourceId: "science.sentinel-1.standard.v1",
    nextResourceId: "science.whu.clcd.v1",
    current: { start: "2026-09-04", end: "2026-12-04" },
    savedPreHistorical: null,
    fallbackModern: FALLBACK_MODERN,
  });
  assert.equal(clamped.changed, true);
  assert.deepEqual(clamped.next, { start: "2020-01-01", end: "2025-12-31" });

  const kept = resolveDateWindowOnResourceSwitch({
    prevResourceId: "science.sentinel-1.standard.v1",
    nextResourceId: "science.whu.clcd.v1",
    current: { start: "2018-01-01", end: "2022-12-31" },
    savedPreHistorical: null,
    fallbackModern: FALLBACK_MODERN,
  });
  assert.equal(kept.changed, false);
  assert.deepEqual(kept.next, { start: "2018-01-01", end: "2022-12-31" });

  const range = defaultRecentDateRange(new Date("2026-12-04T12:00:00Z"));
  assert.deepEqual(range, { start: "2026-09-04", end: "2026-12-04" });
});
