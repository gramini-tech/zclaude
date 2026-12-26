// What the page works out from the events of a session that it holds: which of them still count after
// rewinds, who answered what, what runs, and what a rewind would undo.

import assert from "node:assert/strict";
import test from "node:test";

import { createReading, liveEvents, prompts, rewindCost } from "../rust/assets/app/reading.js";

const at = (seq, event, extra = {}) => ({ seq, at_ms: seq * 1000, event, ...extra });
const owner = { is: "owner", at: "terminal" };
const said = (seq, words) => at(seq, "said", { id: `i${seq}`, by: owner, content: [{ kind: "text", text: words }] });
const answered = (seq, ask, value) => at(seq, "answered", { ask, value, by: owner });
const calls = (seq, ...names) =>
  at(seq, "replied", { parts: names.map((name) => ({ type: "tool_use", id: `${name}${seq}`, name })) });
const ran = (seq, path) =>
  at(seq, "ran", {
    call: `c${seq}`,
    how: "ok",
    shown: [{ kind: "diff", file: { to: "file", path }, before: null, after: "a", added: 2, removed: 1 }],
  });

test("reading: a rewind takes back what came after its target, and a rewind of that rewind brings it back", () => {
  const events = [
    said(1, "one"),
    said(2, "two"),
    at(3, "rewound", { to: 2 }),
    said(4, "four"),
    at(5, "rewound", { to: 3 }),
    said(6, "six"),
  ];
  assert.deepEqual(
    liveEvents(events).map((event) => event.seq),
    [1, 2, 5, 6],
    "the second rewind goes to just before the first, which undoes it",
  );
  const reading = createReading();
  assert.equal(reading.add(said(1, "one")), true);
  assert.equal(reading.add(said(1, "again")), false, "an event read twice changes nothing");
  for (const event of events.slice(1)) reading.add(event);
  assert.deepEqual([...reading.dead()], [3, 4]);
  reading.add(at(7, "rewound", { to: 1 }));
  assert.deepEqual([...reading.dead()], [1, 2, 3, 4, 5, 6], "going back to the very start takes everything back");
});

test("reading: a stretch from before goes in front, one that is let go is held no more, and a rewind counts over all that is held", () => {
  const reading = createReading();
  for (const event of [said(5, "five"), answered(6, "q", "later"), at(7, "rewound", { to: 4 })]) reading.add(event);
  assert.deepEqual([...reading.dead()], [5, 6]);
  reading.before([said(1, "one"), answered(2, "q", "first"), said(3, "three"), said(4, "four")]);
  assert.deepEqual(
    reading.events.map((event) => event.seq),
    [1, 2, 3, 4, 5, 6, 7],
  );
  assert.deepEqual([...reading.dead()], [4, 5, 6], "what was read later is taken back as well");
  assert.equal(reading.answerTo("q").value, "later", "the last answer is the one that counts");
  assert.equal(reading.seq, 7);
  reading.forget(3);
  assert.deepEqual([reading.events[0].seq, reading.seq], [4, 7]);
});

test("reading: what runs is every call of this turn without its result, and a fold-up until its window", () => {
  const reading = createReading();
  let seq = 0;
  const add = (event) => reading.add({ seq: ++seq, at_ms: seq, ...event });
  reading.add(calls(++seq, "look", "shell"));
  assert.deepEqual(reading.running(), ["look", "shell"]);
  add({ event: "ran", call: "look1", how: "ok" });
  assert.deepEqual(reading.running(), ["shell"]);
  assert.equal(reading.isStopped(), false);
  add({ event: "ended", said: [], how: "stopped" });
  assert.deepEqual([reading.running(), reading.isStopped()], [[], true], "a turn that ended runs nothing");
  for (const end of [{ event: "window" }, { event: "folding", off: true }]) {
    add({ event: "folding" });
    assert.deepEqual(reading.running(), ["compact"]);
    add(end);
    assert.deepEqual(reading.running(), []);
  }
});

test("reading: what going back would undo counts the live changes from there, once per file", () => {
  const events = [
    said(1, "one"),
    ran(2, "a.rs"),
    ran(3, "b.rs"),
    ran(4, "a.rs"),
    at(5, "rewound", { to: 3 }),
    said(6, "six"),
    at(7, "ran", { call: "c7", how: "ok", shown: [], touched: [{ path: "c.rs", before: "absent", after: "absent" }] }),
  ];
  assert.deepEqual(
    rewindCost(events, 3),
    [["c.rs", { added: 0, removed: 0 }]],
    "what the rewind took back is not undone again",
  );
  assert.deepEqual(rewindCost(events, 1), [
    ["a.rs", { added: 2, removed: 1 }],
    ["c.rs", { added: 0, removed: 0 }],
  ]);
  assert.deepEqual(rewindCost(events, 8), []);
  assert.deepEqual(
    prompts(events).map((prompt) => prompt.seq),
    [1, 6],
    "only your own words that still count are where a rewind can go",
  );
});
