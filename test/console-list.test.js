// The list of a session: what a card and a page say of it, its rows, and when it is read.

import assert from "node:assert/strict";
import test from "node:test";

import { countText, createListPanel, listedText, timeText } from "../rust/assets/app/pages/list-panel.js";
import { read } from "./console-dom.js";
import { installFakeDocument, settled } from "./console-world.js";

installFakeDocument();

const ROW = {
  id: "a/i1",
  rank: 3,
  kind: "development",
  text: "parse dates",
  words: "read the dates as UTC",
  state: "timed out",
  why: "",
  status: "two of four cases pass",
  status_ms: Date.now() - 120_000,
  since_ms: Date.now() - 60_000,
  spent_ms: 6 * 60_000,
  within_ms: 5 * 60_000,
  owner: "a",
  check: "grep -q UTC out.txt",
};

function world(answers) {
  const calls = [];
  const get = async (path) => {
    calls.push(path);
    if (answers[path] === undefined) throw new Error("out of reach");
    return answers[path];
  };
  return { calls, panel: createListPanel({ api: { get }, id: "s 1" }) };
}

function unfold(node, open = true) {
  node.open = open;
  node.dispatch("toggle");
  return settled();
}

test("a count names what somebody has to look at, and nothing where there is no list", () => {
  assert.equal(countText({ open: 0, closed: 0 }), "");
  assert.equal(countText({}), "");
  assert.equal(countText({ open: 2, closed: 4 }), "4/6 verified");
  assert.equal(
    countText({ open: 3, closed: 0, urgent: 1, errored: 2, late: 1 }),
    "0/3 verified, 1 urgent, 2 errored, 1 over time",
  );
});

test("the list is read when it is opened, and again after a change only while it is open", async () => {
  const { calls, panel } = world({ "/sessions/s%201/list": { rows: [ROW] } });
  panel.update({ open: 0, closed: 0 });
  assert.equal(panel.node.hidden, true);
  panel.update({ open: 1, closed: 0 });
  assert.equal(panel.node.hidden, false);
  assert.match(read(panel.node), /List: 0\/1 verified/u);
  panel.changed();
  assert.deepEqual(calls, [], "nobody looks");
  await unfold(panel.node);
  assert.deepEqual(calls, ["/sessions/s%201/list"]);
  assert.match(read(panel.node), /3 a\/i1 parse dates “read the dates as UTC” development timed out/u);
  assert.match(read(panel.node), /a grep -q UTC out\.txt/u);
  assert.match(read(panel.node), /timed out two of four cases pass \(2 m ago\)/u);
  panel.changed();
  panel.changed();
  await new Promise((done) => setTimeout(done, 300));
  assert.equal(calls.length, 2, "one reading for a burst");
  await unfold(panel.node, false);
  panel.changed();
  panel.stop();
  assert.equal(calls.length, 2);
});

test("an item opens onto its history, and what cannot be read is said", async () => {
  const steps = [{ at_ms: Date.now(), by: "cdeck", said: "verified (its check passes)" }];
  const { panel } = world({
    "/sessions/s%201/list": { rows: [ROW] },
    "/sessions/s%201/list?item=a%2Fi1": { steps },
  });
  await unfold(panel.node);
  const history = panel.node.byTag("details").at(-1);
  await unfold(history);
  assert.match(read(history), /cdeck verified \(its check passes\)/u);
  const { panel: away } = world({});
  await unfold(away.node);
  assert.match(read(away.node), /out of reach/u);
});

test("time is what an item took of what it has, and a change of an unknown kind keeps its word", () => {
  assert.match(timeText(ROW), / of /u);
  assert.match(timeText({ spent_ms: 0, within_ms: 60_000 }), /given$/u);
  const texts = new Map();
  assert.deepEqual(listedText({ item: "i1", change: { do: "add", text: "x" } }, texts), ["☐", "listed i1: x"]);
  assert.deepEqual(listedText({ item: "i1", change: { do: "dreamt" } }, texts), ["·", "dreamt i1: x"]);
  assert.equal(listedText({ item: "i1", change: { do: "noticed" } }, texts), null);
  const hold = { do: "set", hold: { why: "no key" }, check: { run: "ls" }, needs: [] };
  assert.deepEqual(listedText({ item: "i1", change: hold }, texts), [
    "·",
    "changed i1: x (hold no key, check run ls, needs none)",
  ]);
});
