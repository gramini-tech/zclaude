// A session's log as the page draws it: every kind of event, one from a newer version, the quiet
// facts, the plan, a fold-up, a rewind that takes a rewind back, and a long one of which only the
// stretches near the reader are held.

import assert from "node:assert/strict";
import test from "node:test";

import { callSubject, createLog, endText, STRETCH } from "../rust/assets/app/pages/team-log.js";
import { createReading } from "../rust/assets/app/reading.js";
import { buttonNamed, read } from "./console-dom.js";
import { installFakeDocument, NOW } from "./console-world.js";

installFakeDocument();

const owner = { is: "owner", at: "terminal" };
const text = (words) => [{ kind: "text", text: words }];

/** A log with its reading, fed events numbered as the daemon numbers them. */
function logOf({ canRewind = true } = {}) {
  const reading = createReading();
  const done = [];
  const note = (what) => {
    done.push(what);
  };
  const hooks = {
    retry: () => note("retry"),
    putBack: (seq) => note(`put ${seq}`),
    canRewind: () => canRewind,
    eventAt: (seq) => reading.events.find((event) => event.seq === seq),
    promptAt: (seq) => {
      const found = reading.events.find((event) => event.seq === seq && event.event === "said");
      return found?.content[0].text;
    },
    earlier: () => note("earlier"),
  };
  const log = createLog({ ctx: { session: "s", api: {} }, reading, hooks });
  let seq = 0;
  const add = (...bodies) => {
    const events = bodies.map((body) => ({ seq: ++seq, at_ms: NOW + seq, ...body }));
    for (const event of events) reading.add(event);
    log.append(events);
  };
  // Every line, whichever stretch it stands in.
  const [events] = log.node.byClass("events");
  const items = {
    get children() {
      return events.children.flatMap((stretch) => stretch.children);
    },
    byClass: (name) => events.byClass(name),
  };
  const lines = () => items.children.map((node) => read(node));
  return { log, events, reading, add, items, lines, done };
}

const told = (key, value, words) => ({ event: "told", key, value, text: words });

test("team log: every kind of event has a line of its own words, and a kind from a newer version says so", () => {
  const { add, lines } = logOf();
  add(
    { event: "opened", cwd: "/w", machine: "studio", harness: "native" },
    { event: "window", system: "a", tools: "b", upto: 0 },
    { event: "said", id: "i", by: owner, content: text("go on") },
    { event: "said", id: "k", by: { is: "session", session: "kid" }, content: text("done it") },
    {
      event: "replied",
      id: "r",
      upto: 3,
      stop: "calls",
      parts: [
        { type: "text", text: "I will look." },
        { type: "thinking", thinking: "hm", signature: "x" },
        { type: "redacted_thinking", data: "x" },
        { type: "tool_use", id: "c", name: "shell", input: { run: "ls" } },
        { type: "new_part", say: "a new part" },
      ],
    },
    { event: "ran", call: "c", how: { failed: { exit: 2 } }, ms: 72_000, shown: [] },
    { event: "ran", call: "other", how: "ok", shown: [] },
    { event: "asked", id: "a", title: "Publish it?", want: { kind: "text" }, from: "s" },
    { event: "answered", ask: "a", value: "yes", by: owner },
    { event: "asked", id: "a2", title: "UTC?", want: { kind: "text" }, from: "s", undoable: true },
    { event: "answered", ask: "a2", value: "UTC", by: { is: "harness" }, assumed: true },
    { event: "listed", item: "1", change: { do: "add", text: "ship it" } },
    { event: "listed", item: "1", change: { do: "close", evidence: "c", level: "ran" } },
    { event: "listed", item: "2", change: { do: "add", text: "why?", question: true } },
    { event: "listed", item: "2", change: { do: "drop", owner_words: "no" } },
    { event: "listed", item: "3", change: { do: "add", text: "the export", kind: "development" } },
    { event: "listed", item: "3", change: { do: "start" } },
    { event: "listed", item: "3", change: { do: "set", rank: 2, needs: ["a/i1"] } },
    { event: "listed", item: "3", change: { do: "verify", ok: false, shown: "exit 1" } },
    { event: "listed", item: "3", change: { do: "give", to: "a" } },
    { event: "noted", id: "n", text: "the port is 8003" },
    { event: "later", id: "l", due_ms: NOW, prompt: "look again" },
    { event: "woke", later: "l", late_ms: 0, result: "needs_you" },
    { event: "set", values: { mode: "plan" } },
    { event: "ended", said: ["i"], how: "stopped" },
    { event: "ended", said: [], how: "refused" },
    { event: "ended", said: [], how: "done" },
    { event: "seen", from: 0, len: 9 },
    { event: "closed" },
    { event: "dreamt", of: ["sheep"] },
  );
  const all = lines().join("\n");
  for (const words of [
    "Opened in /w on studio, native",
    "❯ go on",
    "↳ team kid done it",
    "I will look.",
    "thinking (hidden)",
    "shell ls · 1 m 12 s, exit 2",
    "a new part",
    "Publish it? → yes (you, at the terminal)",
    "UTC? → assumed: UTC",
    "▲ assumed: UTC",
    "listed 1: ship it",
    "verified 1: ship it",
    "listed 2: why?",
    "cancelled 2: why? (no)",
    "begun 3: the export",
    "changed 3: the export (rank 2, needs a/i1)",
    "not done 3: the export (exit 1)",
    "reassigned 3: the export (to a)",
    "noted: the port is 8003",
    "look again",
    "woke: needs you",
    'mode = "plan"',
    "■ stopped",
    "The model refused.",
    "its record is not on this machine any more.",
    "The session ended.",
    "(something this version cannot show: dreamt)",
  ]) {
    assert.ok(all.includes(words), `${words} is missing from:\n${all}`);
  }
});

test("team log: a fold-up is one quiet line that opens onto the summary", () => {
  const { add, items } = logOf();
  add({ event: "folded", summary: `We fixed the parser.\n\n${"a long account of it ".repeat(100)}` });
  const [fold] = items.children;
  assert.equal(fold.tagName, "DETAILS");
  assert.equal(fold.className, "fold fact");
  assert.equal(read(fold), "folded up: We fixed the parser.", "nothing of the summary is drawn until it is opened");
  fold.open = true;
  fold.dispatch("toggle");
  assert.match(read(fold), /a long account of it/u);
});

test("team log: an ACP agent's plan is a list of steps with their states", () => {
  const { add, items } = logOf();
  const value = {
    kind: "steps",
    steps: [
      { label: "Read the code", state: "done" },
      { label: "Fix it", state: "running" },
    ],
  };
  add(told("plan", value, "Read the code: done\nFix it: running"));
  const [line] = items.children;
  assert.deepEqual(
    line.byTag("LI").map((li) => li.className),
    ["step done", "step running"],
  );
  assert.match(read(line), /Read the code \(done\) . Fix it \(running\)/u);
});

test("team log: what the model was told at the start is one dim line that opens, never a wall of text", () => {
  const { add, items } = logOf();
  const wall = "x".repeat(2000);
  add(
    told("agent", {}, wall),
    told("taught", [], wall),
    told("rule.a", { wants: "change" }, wall),
    told("instructions", null, wall),
    told("house.did", null, wall),
    told("date", "2026-12-25", "The date is 2026-12-25."),
  );
  assert.equal(items.children.length, 1);
  const [group] = items.children;
  assert.equal(group.className, "fold told");
  assert.equal(group.open, false);
  assert.equal(group.children.at(0).textContent, "6 facts: agent, taught, rule.a, instructions +2");
  assert.doesNotMatch(read(group), /x{200}/u, "none of the walls is drawn before it is opened");
  const one = group.byClass("fact")[0];
  one.open = true;
  one.dispatch("toggle");
  assert.match(read(one), /x{2000}/u);

  add({ event: "noted", id: "n", text: "between" }, told("boot", 1, "Booted."));
  assert.equal(items.children.length, 3, "a later fact after other lines starts a line of its own");
  assert.equal(items.children.at(2).className, "fold fact");
  add(told("boot2", 1, "Again."));
  assert.equal(items.children.length, 3);
  assert.match(items.children.at(2).children.at(0).textContent, /^2 facts: boot, boot2$/u);
});

test("team log: a setting the harness refused and a member started or done are said aloud", () => {
  const { add, lines } = logOf();
  add(
    told("set.mode", { refused: "no", value: "bypass" }, "mode was not set: no"),
    told("child.k1", { outcome: "the tests pass" }, ""),
    told("child.k1", false, ""),
  );
  assert.deepEqual(lines(), ["⚠ mode was not set: no", "↳ a member started: the tests pass", "↳ a member is done"]);
});

test("team log: a rewind says where it went and offers to put it back; a rewind of a rewind says undone", () => {
  const { add, items, done } = logOf();
  add(
    { event: "said", id: "a", by: owner, content: text("first") },
    { event: "said", id: "b", by: owner, content: text("second") },
    {
      event: "rewound",
      to: 2,
      touched: [{ path: "a.rs", before: "absent", after: "absent" }],
      left: ["b.rs: changed since"],
    },
  );
  const rewind = items.children.at(2);
  assert.match(
    read(rewind),
    /⤺ went back to before “second”, 1 file put back Put back not put back: b\.rs: changed since/u,
  );
  buttonNamed(rewind, "Put back").click();
  assert.deepEqual(done, ["put 3"]);
  assert.equal(items.children.at(1).className, "line said rewound");

  add({ event: "rewound", to: 3, touched: [], left: [] });
  const undo = items.children.at(3);
  assert.match(read(undo), /^⤺ undone: the rewind to before “second” counts no more, and what it took back is back/u);
  assert.doesNotMatch(read(undo), /went back to before/u);
  assert.equal(items.children.at(1).className, "line said", "what was taken back counts again");
  assert.equal(items.children.at(2).className, "line note rewound");
  assert.equal(buttonNamed(rewind, "Put back").hidden, true);
});

test("team log: a turn that failed says why, what to do and offers to try again", () => {
  const { add, events, done } = logOf();
  add({ event: "ended", said: [], how: { failed: { what: "No account has room.", next: "Add one.", again_ms: NOW } } });
  assert.match(read(events), /! No account has room\. Add one\. It may work again at \d\d:\d\d\. Retry/u);
  buttonNamed(events, "Retry").click();
  assert.deepEqual(done, ["retry"]);
});

test("team log: a path in the session's folder is written from there", () => {
  const { add, events } = logOf();
  const call = (id, path) => ({ type: "tool_use", id, name: "look", input: { path } });
  add(
    { event: "opened", cwd: "/w", machine: "studio", harness: "native" },
    { event: "replied", id: "r", upto: 1, stop: "calls", parts: [call("a", "/w/src/a.rs"), call("b", "/etc/w/b")] },
  );
  assert.match(read(events), /look src\/a\.rs .*look \/etc\/w\/b/u);
});

test("team log: what a call is about comes from its input, and how it ended is worded", () => {
  assert.equal(callSubject({ changes: [{ path: "a" }, { path: "a" }, { path: "b" }] }), "a, b");
  assert.equal(callSubject({ ops: [{ pattern: "x" }] }), "x");
  const ops = [
    { read: "a", from: 2 },
    { read: { path: "b" } },
    { find: "x", in: "src" },
    { list: { path: "c" } },
    "d",
    null,
  ];
  assert.equal(callSubject({ ops }), "a, b, x, c, d");
  assert.equal(callSubject({ run: "cargo\ntest" }), "cargo");
  assert.equal(callSubject({}), "");
  assert.deepEqual(
    [
      "ok",
      "stopped",
      "timed_out",
      "unknown",
      { denied: "no" },
      { failed: { exit: 2 } },
      { failed: { exit: null } },
    ].map(endText),
    ["", "stopped", "timed out", "nobody knows what it did", "refused: no", "exit 2", "failed"],
  );
});

test("team log: several questions are told by their short names with what was chosen, the whole of them a fold away", () => {
  const { add, items, lines } = logOf();
  const long = "A report reads the old table. Should it stay for one release?";
  const option = (label) => ({ value: label, label });
  const fields = [
    { key: "q0", label: long, help: "Old table", is: { kind: "choice", options: [option("Keep all (Recommended)")] } },
    { key: "q1", label: "Which exports?", help: "", is: { kind: "choice", many: true, options: [option("Invoices")] } },
  ];
  add({ event: "asked", id: "a", title: "Old table, Exports", want: { kind: "form", fields }, from: "s" });
  assert.deepEqual(lines(), ["? Old table, Exports"]);
  add({ event: "answered", ask: "a", value: { q0: "Keep all (Recommended)", q1: ["Invoices", "own"] }, by: owner });
  const [said] = items.byClass("said-back");
  assert.equal(said.children[0].textContent, "Old table: Keep all\nWhich exports?: Invoices, own (you, at the terminal)");
  const fold = items.byClass("fold").at(-1);
  assert.equal(read(fold), "the question", "nothing of it is drawn until it is opened");
  fold.open = true;
  fold.dispatch("toggle");
  assert.match(read(fold), /A report reads the old table/u);
});

test("team log: what came before is put above, and joins what later lines had finished without it", () => {
  const { log, reading, lines } = logOf();
  const [asked, replied, ran, answered, last] = [
    { seq: 1, event: "asked", id: "a", title: "Go?", want: { kind: "text" }, from: "s" },
    { seq: 2, event: "replied", id: "r", parts: [{ type: "tool_use", id: "c", name: "shell", input: { run: "ls" } }] },
    { seq: 3, event: "ran", call: "c", how: "ok", shown: [] },
    { seq: 4, event: "answered", ask: "a", value: "yes", by: owner },
    { seq: 5, event: "noted", id: "n", text: "the end" },
  ];
  const later = [ran, answered, last];
  for (const event of later) reading.add(event);
  log.append(later);
  assert.deepEqual(lines(), ["✔ call", "✎ noted: the end"], "a result without its call stands alone");
  reading.before([asked, replied]);
  log.prepend([asked, replied]);
  assert.deepEqual(lines(), ["? Go? → yes (you, at the terminal)", "✔ shell ls", "✎ noted: the end"]);
});

test("team log: a long one keeps its newest stretches while its end is read, and none goes from under a reader", () => {
  const { log, events, items, done } = logOf();
  const notes = (from, to) =>
    Array.from({ length: to - from }, (_, n) => ({ seq: from + n + 1, event: "noted", id: `${n}`, text: "x" }));
  assert.equal(log.append(notes(0, 4 * STRETCH)).gone, 0);
  assert.equal(events.children.length, 4);
  const { added, gone } = log.append(notes(4 * STRETCH, 4 * STRETCH + 1));
  assert.deepEqual([added, gone], [1, STRETCH], "one more line lets the oldest stretch go");
  assert.equal(items.children.length, 3 * STRETCH + 1);

  // The reader scrolls up to the beginning of what is shown.
  Object.assign(log.node, { scrollHeight: 9000, clientHeight: 500, scrollTop: 5000 });
  log.node.dispatch("scroll");
  log.hasEarlier(true);
  log.node.scrollTop = 300;
  log.node.dispatch("scroll");
  assert.deepEqual(done, ["earlier"], "near the beginning, what came before is asked for");
  assert.equal(log.atEnd(), false);
  assert.equal(log.append(notes(4 * STRETCH + 1, 6 * STRETCH)).gone, 0);
  assert.equal(log.node.scrollTop, 300, "and nothing moves");

  log.node.top = 100;
  log.show({ getBoundingClientRect: () => ({ top: 640 }) });
  assert.equal(log.node.scrollTop, 840, "what is shown stands at the top, by the log's own scrolling");
});

test("team log: the answer to a command stands under what was typed", () => {
  const { add, lines } = logOf();
  add({ event: "shown", id: "o1", asked: "/goal", blocks: [{ kind: "text", text: "No goal is set." }] });
  assert.equal(lines().length, 1);
  assert.match(lines()[0], /^❯ \/goal\s*No goal is set\.$/u);
});
