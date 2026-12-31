// A session's log as the page draws it, from what the daemon's own teller told of recorded sessions:
// every kind of event, one from a newer version, the quiet facts, the plan, a fold-up, a rewind that
// takes a rewind back, and a long one of which only the stretches near the reader are held.

import assert from "node:assert/strict";
import test from "node:test";

import { createScreen, seqOf } from "../rust/assets/app/agui.js";
import { callSubject, createLog, endText, STRETCH } from "../rust/assets/app/pages/team-log.js";
import { buttonNamed, read } from "./console-dom.js";
import { notes, recorded, screenOf } from "./console-told.js";
import { installFakeDocument } from "./console-world.js";

installFakeDocument();

/** A log with its screen; `tell` takes events of the stream and draws what is whole, as the page does. */
function logOf({ canRewind = true } = {}) {
  const screen = createScreen();
  const done = [];
  const note = (what) => {
    done.push(what);
  };
  const hooks = {
    retry: () => note("retry"),
    putBack: (seq) => note(`put ${seq}`),
    canRewind: () => canRewind,
    earlier: () => note("earlier"),
  };
  const ctx = { session: "s1", api: {}, cwd: "/w/shop" };
  const log = createLog({ ctx, screen, hooks });
  const tell = (events) => {
    const fresh = new Set();
    for (const event of events) fresh.add(screen.take(event));
    fresh.delete(null);
    for (const message of fresh) if (seqOf(message) === undefined) log.write(message);
    log.draw([...fresh].filter((message) => seqOf(message) !== undefined));
    log.markUndone();
  };
  /** The steps `from` to `to` of a record, each told by itself. */
  const play = (name, to = Infinity, from = 0) => {
    for (const { told } of recorded(name).steps.slice(from, to)) tell(told);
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
  return { log, events, screen, tell, play, items, lines, done };
}

const open = (fold) => {
  fold.open = true;
  fold.dispatch("toggle");
};

test("team log: every kind of event has a line of its own words, and a kind from a newer version says so", () => {
  const { play, lines, items } = logOf();
  play("kinds");
  const all = lines().join("\n");
  for (const words of [
    "▸ session s1 on native: /w/shop",
    "❯ go on",
    "↳ team kid done it",
    "I will look.",
    "thinking (hidden)",
    "shell ls · 1 m 12 s, exit 2",
    "a new part",
    "✔ call",
    "? Publish it? → yes (you, at the terminal)",
    "? UTC? → assumed: UTC",
    "☐ listed i1: ship it",
    "✔ verified i1: ship it",
    "☐ listed i2: the export",
    "▸ begun i2: the export",
    "i2 now has priority 2, needs i1",
    "✘ not done i2: the export (exit 1)",
    "→ reassigned i2: the export (to a)",
    "– cancelled i2: the export (no)",
    "✎ noted: the port is 8003",
    ": look again",
    "⏲ woke: needs you",
    "✆ to you: It is published.",
    "⚙ set mode = plan",
    "folding the conversation up",
    "■ stopped",
    "! The model refused.",
    "its record is not on this machine any more",
    "(dreamt of a newer version)",
    "× the session has ended",
  ]) {
    assert.ok(all.includes(words), `${words} is missing from:\n${all}`);
  }
  assert.ok(
    lines().some((line) => /^❯ \/goal\s*No goal is set\.$/u.test(line)),
    "the answer to a command stands under what was typed",
  );
  const fold = items.byClass("fact").find((one) => read(one).startsWith("folded up"));
  assert.equal(read(fold), "folded up: We fixed the parser.", "nothing of the summary is drawn until it is opened");
  open(fold);
  assert.match(read(fold), /A long account of it/u);
});

test("team log: a turn that failed says why, what to do and offers to try again, until somebody goes on", () => {
  const { play, events, lines, done } = logOf();
  play("kinds", 32);
  assert.match(read(events), /! No account has room\. Add one\. It may work again at \d\d:\d\d\. Retry/u);
  buttonNamed(events, "Retry").click();
  assert.deepEqual(done, ["retry"]);
  assert.equal(lines().at(-2), "❯ once more");
  play("talk", 7, 6);
  assert.equal(buttonNamed(events, "Retry"), null);
});

test("team log: what the model was told is dim lines that open, and what a person has to know is said aloud", () => {
  const { play, items, lines } = logOf();
  play("start", 7);
  assert.equal(items.children.length, 2);
  const group = items.children[1];
  assert.deepEqual([group.className, group.open], ["fold told", false]);
  assert.equal(group.children.at(0).textContent, "6 facts: agent, taught, rule.a, instructions +2");
  const wall = /(?:A long rule\. ){9}/u;
  assert.doesNotMatch(read(group), wall, "none of the walls is drawn before it is opened");
  const [one] = group.byClass("fact");
  open(one);
  assert.match(read(one), wall);

  play("start", 9, 7);
  assert.equal(items.children.length, 4, "a later fact after other lines starts a line of its own");
  assert.equal(items.children[3].className, "fold fact");
  open(items.children[3]);
  assert.match(read(items.children[3]), /fn main\(\) \{\}/u, "with what it is about");
  play("start", 10, 9);
  assert.match(items.children.at(-1).children.at(0).textContent, /^2 facts: boot, boot2$/u);

  play("start", Infinity, 10);
  assert.deepEqual(lines().slice(4, 7), [
    "⚠ mode was not set: no",
    "↳ a member works on: the tests pass",
    "↳ a member is done",
  ]);
  const plan = items.children.at(-1);
  assert.deepEqual(
    plan.byTag("LI").map((li) => li.className),
    ["step done", "step running"],
  );
  assert.match(read(plan), /Read the code \(done\) . Fix it \(running\)/u);
});

test("team log: a rewind says where it went and offers to put it back; a rewind of a rewind says undone", () => {
  const { play, items, done } = logOf();
  play("back", 11);
  const [said] = items.children.filter((node) => read(node) === "❯ second with more");
  const rewind = items.children.at(-1);
  assert.match(
    read(rewind),
    /⤺ went back to before “second”, 1 file put back Put back not put back: b\.rs: changed since/u,
  );
  buttonNamed(rewind, "Put back").click();
  assert.deepEqual(done, ["put 11"]);
  assert.equal(said.className, "line said rewound");
  assert.equal(items.children[1].className, "line said");

  play("back", 12, 11);
  const undo = items.children.at(-1);
  assert.match(read(undo), /^⤺ undone: the rewind to before “second” counts no more, and what it took back is back/u);
  assert.equal(said.className, "line said", "what was taken back counts again");
  assert.equal(rewind.className, "line note rewound");
  assert.equal(buttonNamed(rewind, "Put back").hidden, true);
});

test("team log: a call is one line with its files written from the session's folder, filled in when it ends", () => {
  const { play, lines, items } = logOf();
  play("talk", 5);
  assert.equal(lines().at(-1), "The first . … look src/a.rs … look /etc/w/b");
  play("talk", 8, 5);
  assert.equal(items.byClass("call").length, 2, "an end is no line of its own");
  assert.match(read(items.byClass("reply")[0]), /✔ look src\/a\.rs ✔ look/u);
  const { play: change, lines: changed } = logOf();
  change("back", 4);
  assert.equal(changed().at(-1), "✔ change a.rs · +3 -1");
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
  const { play, items, lines } = logOf();
  play("forms", 2);
  assert.equal(lines()[1], "? Old table, Exports");
  play("forms", 3, 2);
  const [said] = items.byClass("said-back");
  assert.equal(said.children[0].textContent, "Old table: Keep all\nWhich exports? Invoices, own (you, at the terminal)");
  const fold = items.byClass("fold").at(-1);
  assert.equal(read(fold), "the question", "nothing of it is drawn until it is opened");
  open(fold);
  assert.match(read(fold), /A report reads the old table/u);
});

test("team log: words on their way show as they come, and why they are asked for again", () => {
  const { tell, log, lines } = logOf();
  const live = () => log.node.byClass("live").map((node) => read(node));
  tell([{ type: "REASONING_MESSAGE_START", messageId: "r.thought", role: "reasoning" }]);
  tell([{ type: "REASONING_MESSAGE_CONTENT", messageId: "r.thought", delta: "Hm" }]);
  assert.deepEqual(live(), ["thinking…"]);
  tell([{ type: "TEXT_MESSAGE_START", messageId: "r", role: "assistant" }]);
  tell([{ type: "TEXT_MESSAGE_CONTENT", messageId: "r", delta: "Half a " }]);
  tell([{ type: "TEXT_MESSAGE_CONTENT", messageId: "r", delta: "*word*" }]);
  assert.deepEqual(live(), ["Half a *word*"]);
  tell([{ type: "TEXT_MESSAGE_END", messageId: "r", metadata: { cdeck: { void: true, why: "it is busy" } } }]);
  assert.deepEqual(live(), ["asking again: it is busy"]);
  tell([{ type: "TEXT_MESSAGE_START", messageId: "r~2", role: "assistant" }]);
  tell([{ type: "TEXT_MESSAGE_CONTENT", messageId: "r~2", delta: "All of *it*" }]);
  tell([{ type: "TEXT_MESSAGE_END", messageId: "r~2", metadata: { cdeck: { seq: 3 } } }]);
  assert.deepEqual([live(), lines()], [[], ["All of it"]], "the whole of it takes their place");
});

test("team log: what came before is put above, and joins what later lines had finished without it", () => {
  const { log, screen, lines } = logOf();
  const all = screenOf(recorded("talk").steps).messages;
  const [earlier, later] = [all.slice(0, 4), all.slice(4)];
  screen.take({ type: "MESSAGES_SNAPSHOT", messages: later });
  log.draw(later);
  const alone = ["✔ call", "❯ and the footer", "✔ call", "⚙ set mode = plan", "Both are fixed."];
  assert.deepEqual(lines(), alone, "a result without its call stands alone");
  log.prepend(screen.before(earlier));
  assert.deepEqual(lines(), [
    "▸ session s1 on native: /w/shop",
    "❯ Fix the shop",
    "? Which one? → the first (you, at the console)",
    "The first . ✔ look src/a.rs ✔ look /etc/w/b",
    "❯ and the footer",
    "⚙ set mode = plan",
    "Both are fixed.",
  ]);
});

test("team log: a long one keeps its newest stretches while its end is read, and none goes from under a reader", () => {
  const { log, events, items, done } = logOf();
  assert.equal(log.draw(notes(1, 4 * STRETCH)).gone, 0);
  assert.equal(events.children.length, 4);
  const { added, gone } = log.draw(notes(4 * STRETCH + 1, 1));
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
  assert.equal(log.draw(notes(4 * STRETCH + 2, 2 * STRETCH)).gone, 0);
  assert.equal(log.node.scrollTop, 300, "and nothing moves");

  log.node.top = 100;
  log.show({ getBoundingClientRect: () => ({ top: 640 }) });
  assert.equal(log.node.scrollTop, 840, "what is shown stands at the top, by the log's own scrolling");
});
