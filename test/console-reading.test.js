// What the page works out from a session's events (session/reading.rs, its side): which events
// still count after rewinds, the open asks with since when, the team's assumed choices, its last
// words, its options, and what a rewind would undo.

import assert from "node:assert/strict";
import test from "node:test";

import { createReading, liveEvents, prompts, rewindCost } from "../rust/assets/app/reading.js";

const at = (seq, event, extra = {}) => ({ seq, at_ms: seq * 1000, event, ...extra });
const owner = { is: "owner", at: "terminal" };
const said = (seq, words) => at(seq, "said", { id: `i${seq}`, by: owner, content: [{ kind: "text", text: words }] });
const asked = (seq, id, extra = {}) => at(seq, "asked", { id, from: "s", title: id, want: { kind: "text" }, ...extra });
const answered = (seq, ask, value, assumed = false) =>
  at(seq, "answered", { ask, value, by: { is: "harness" }, assumed });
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
  assert.equal(reading.view().title, "", "and with it the title it had read");
});

test("reading: each open ask says since when it waits, longest first; an assumed choice is the ask with its value, replaced when answered again", () => {
  const reading = createReading();
  reading.add(said(1, "do it"));
  reading.add(asked(2, "late", { stops: "nothing" }));
  reading.add(asked(3, "soon"));
  reading.add(answered(4, "late", "UTC", true));
  const view = reading.view();
  assert.deepEqual(
    view.asks.map((ask) => [ask.id, ask.at_ms]),
    [["soon", 3000]],
  );
  assert.equal(view.assumed.length, 1);
  assert.equal(view.assumed[0].ask.id, "late");
  assert.equal(view.assumed[0].value, "UTC");
  reading.add(answered(5, "late", "local", true));
  assert.equal(reading.view().assumed.at(-1).value, "local", "a later assumed answer replaces the one before");
  reading.add(answered(6, "late", "yours"));
  assert.equal(reading.view().assumed.length, 0, "your own answer ends the assumption");
  assert.equal(reading.view().state, "waiting");
  reading.add(answered(7, "soon", "yes"));
  assert.equal(reading.view().state, "working", "the turn goes on: something was said and not yet ended");
});

test("reading: the first line of its last words, and its options as the log sets them", () => {
  const reading = createReading();
  reading.add(at(1, "opened", { id: "s", root: "s", tier: "T3", machine: "m", cwd: "/w", harness: "native" }));
  reading.add(
    at(2, "replied", { id: "r", upto: 1, stop: "done", parts: [{ type: "thinking", thinking: "t", signature: "s" }] }),
  );
  assert.equal(reading.view().last, "", "only words count");
  reading.add(
    at(3, "replied", { id: "r2", upto: 1, stop: "done", parts: [{ type: "text", text: "\n  Second try\nmore\n" }] }),
  );
  assert.equal(reading.view().last, "Second try");
  reading.add(at(4, "set", { values: { mode: "plan", effort: "high" } }));
  reading.add(at(5, "set", { values: { mode: "auto", tier: null } }));
  assert.deepEqual(
    reading.view().set,
    { tier: "T3", mode: "auto", effort: "high" },
    "the tier it opened with stays, a later value wins",
  );
  reading.add(
    at(6, "told", { key: "set.mode", value: { refused: "auto", value: "auto" }, text: "mode was not set: nope" }),
  );
  assert.deepEqual(
    reading.view().set,
    { tier: "T3", mode: "plan", effort: "high" },
    "a setting the harness refused goes back to what it was",
  );
  assert.deepEqual(reading.view().running, []);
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

test("reading: a conversation that is folded up is work until its window, and a member is named by its brief", () => {
  const reading = createReading();
  let seq = 0;
  const add = (event) => reading.add({ seq: ++seq, at_ms: seq, ...event });
  add({ event: "opened", id: "kid", parent: "lead" });
  add({ event: "said", id: "a", by: { is: "session", session: "lead" }, content: [{ text: "Outcome: it runs\nx" }] });
  add({ event: "ended", said: ["a"], how: "done" });
  assert.equal(reading.view().title, "it runs");
  for (const end of [{ event: "window" }, { event: "folding", off: true }]) {
    add({ event: "folding" });
    assert.deepEqual([reading.view().state, reading.view().running], ["working", ["compact"]]);
    add(end);
    assert.deepEqual([reading.view().state, reading.view().running], ["idle", []]);
  }
});
