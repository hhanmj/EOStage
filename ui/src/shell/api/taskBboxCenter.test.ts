import assert from "node:assert/strict";
import test from "node:test";
import { taskBboxCenter } from "./taskCardLogic.ts";

test("task bbox center uses the frozen WGS84 bounds", () => {
  assert.deepEqual(taskBboxCenter([116.5, 31.25, 117.75, 32.25]), { lon: 117.125, lat: 31.75 });
});

test("inverted bbox has no guessed center", () => {
  assert.equal(taskBboxCenter([170, -10, -170, 10]), null);
});

test("absent or invalid bbox has no guessed center", () => {
  for (const bbox of [null, undefined, [0, 0, 1, Number.NaN] as [number, number, number, number], [0, 2, 1, 1] as [number, number, number, number]]) {
    assert.equal(taskBboxCenter(bbox), null);
  }
});
