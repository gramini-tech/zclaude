// What a page works out from the messages of a session: what a rewind took back, how the last turn
// ended, where a rewind can go to and what it would undo.

import assert from "node:assert/strict";
import test from "node:test";

import { isStopped, isUndone, prompts, rewindCost } from "../rust/assets/app/reading.js";
import { recorded, screenOf } from "./console-told.js";

test("reading: a rewind offers your own words that still count, and one of a rewind offers them again", () => {
  const { steps } = recorded("back");
  const at = (count) => prompts(screenOf(steps.slice(0, count)));
  assert.deepEqual(at(10), [
    { seq: 2, words: "first" },
    { seq: 6, words: "second" },
  ]);
  assert.deepEqual(at(11), [{ seq: 2, words: "first" }]);
  assert.deepEqual(at(12), at(10));
  const back = screenOf(steps.slice(0, 11));
  assert.deepEqual(
    [5, 6, 10, 11].map((seq) => isUndone(back, seq)),
    [false, true, true, false],
  );
});

test("reading: going back names each file it puts back, with the lines that are lost", () => {
  const screen = screenOf(recorded("back").steps.slice(0, 10));
  assert.deepEqual(rewindCost(screen, 6), [
    ["a.rs", { added: 2, removed: 0 }],
    ["b.rs", { added: 0, removed: 0 }],
  ]);
  assert.deepEqual(rewindCost(screen, 2)[0], ["a.rs", { added: 5, removed: 1 }]);
  const undone = screenOf(recorded("back").steps.slice(0, 11));
  assert.deepEqual(rewindCost(undone, 11), [["a.rs", { added: 0, removed: 0 }]], "what a rewind put back changes again");
});

test("reading: a turn was stopped until somebody goes on", () => {
  const { steps } = recorded("kinds");
  assert.deepEqual(
    [27, 28, 29, 30].map((count) => isStopped(screenOf(steps.slice(0, count)))),
    [false, true, false, false],
  );
});
