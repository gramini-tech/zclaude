// The deck: one inbox, the longest wait first, one card per team with what it last said and what
// it chose without you, and the age of everything shown when the daemon does not answer.

import assert from "node:assert/strict";
import test from "node:test";

import { createDeck, inbox, teamsOf, useText } from "../rust/assets/app/pages/deck.js";
import { buttonNamed, read } from "./console-dom.js";
import { installFakeDocument, NOW, settled } from "./console-world.js";

installFakeDocument();

const ask = (id, waited, extra = {}) => ({
  id,
  from: "x",
  title: id,
  want: { kind: "text" },
  stops: "all",
  at_ms: NOW - waited,
  ...extra,
});
const row = (id, now = {}, opened = {}) => ({
  opened: { id, root: id, cwd: `/w/${id}`, machine: "studio", harness: "native", ...opened },
  now: {
    state: "idle",
    title: "",
    asks: [],
    open: 0,
    closed: 0,
    item: null,
    assumed: [],
    last: "",
    at_ms: NOW,
    seq: 1,
    ...now,
  },
});
const data = (teams, extra = {}) => ({
  sessions: { teams },
  overview: null,
  lost: null,
  failure: null,
  sessionsAt: NOW,
  ...extra,
});

/** A deck over an API that records what it is sent. */
function deckOf() {
  const sent = [];
  const api = {
    get: async () => ({ harnesses: [] }),
    post: async (path, body) => {
      sent.push({ path, ...body });
      return { taken: true };
    },
  };
  return { deck: createDeck({ api, open: async () => {} }), sent };
}

test("deck: the inbox is every team's open asks, the longest wait first, a member's marked as such", () => {
  const teams = teamsOf([
    row("web", { asks: [ask("new", 1000)] }),
    row("fw", { asks: [ask("old", 800_000)], state: "waiting" }),
    row("kid", { asks: [ask("older", 900_000, { stops: "nothing" })] }, { root: "fw" }),
  ]);
  assert.deepEqual(
    inbox(teams).map((one) => [one.ask.id, one.from]),
    [
      ["older", "kid ↳ member"],
      ["old", "fw"],
      ["new", "web"],
    ],
  );
  const { deck } = deckOf();
  const rows = [row("web", { asks: [ask("new", 1000)] }), row("fw", { asks: [ask("old", 800_000)] })];
  deck.update(data(rows), NOW);
  const titles = deck.node.byTag("H3").map((h) => h.textContent);
  assert.deepEqual(titles, ["old", "new"]);
  const [newest, older, oldest] = [ask("new", 1000), ask("old", 800_000), ask("oldest", 990_000)];
  const later = [row("web", { asks: [newest] }), row("fw", { asks: [older] }), row("x", { asks: [oldest] })];
  deck.update(data(later), NOW);
  assert.deepEqual(
    deck.node.byTag("H3").map((h) => h.textContent),
    ["oldest", "old", "new"],
    "one that shows up later still goes where its wait puts it",
  );
  assert.match(read(deck.node), /stops the team · asked 13 m ago/u);
  assert.match(read(deck.node), /stops the team · asked now/u);
});

test("deck: a card says the item in hand, else what was last said, else how it was asked for", () => {
  const { deck } = deckOf();
  deck.update(
    data([
      row("a", { item: "Fix the webhook", last: "Done the parser.", title: "Please fix" }),
      row("b", { last: "Done the parser.", title: "Please fix" }),
      row("c", { title: "Please fix" }),
      row("d", {}),
      row("e", { state: "closed" }),
    ]),
    NOW,
  );
  assert.deepEqual(
    deck.node.byClass("doing").map((line) => line.textContent),
    [
      "idle: Fix the webhook",
      "idle: Done the parser.",
      "idle: Please fix",
      "idle: no message yet",
      "ended: no message yet",
    ],
  );
  assert.deepEqual(
    deck.node.byClass("asked-for").map((line) => line.textContent),
    ["Please fix", "Please fix"],
    "said once, and not under itself",
  );
  assert.equal(deck.node.byClass("team-main").length, 5);
  assert.match(read(deck.node), /1 ended/u);
});

test("deck: a choice made without you is on the card, and change answers that ask again", async () => {
  const { deck, sent } = deckOf();
  const assumed = [
    { ask: ask("u1", 1000, { title: "Stamps in UTC?", undoable: true, stops: "nothing" }), value: "UTC" },
  ];
  const team = row("web", { assumed, seq: 7 });
  deck.update(data([team]), NOW);
  const [card] = deck.node.byClass("team");
  const summary = card.byTag("SUMMARY")[0];
  assert.equal(summary.textContent, "▲ assumed: Stamps in UTC? → UTC · change");
  assert.equal(card.byClass("team-main")[0].byTag("FORM").length, 0, "no form inside the link");
  const box = card.byTag("TEXTAREA")[0];
  box.value = "local";
  deck.update(data([team]), NOW);
  assert.equal(card.byTag("TEXTAREA")[0], box, "a change on the feed leaves what is being typed");
  card.byTag("FORM")[0].dispatch("submit");
  await settled();
  assert.deepEqual(
    sent.map((one) => [one.path, one.do, one.ask, one.value]),
    [["/sessions/web/orders", "answer", "u1", "local"]],
  );
  const chosen = () => deck.node.byTag("SUMMARY").filter((s) => s.textContent.startsWith("▲")).length;
  const other = row("fw", { assumed: [{ ask: ask("u2", 1000, { title: "Tabs?" }), value: "no" }] });
  deck.update(data([team, other]), NOW);
  assert.equal(chosen(), 2, "one team's choices do not take another's away");
  deck.update(data([row("web"), row("fw")]), NOW);
  assert.equal(chosen(), 0);
});

test("deck: an answer is sent to the team that asked and its card goes when the ask does", async () => {
  const { deck, sent } = deckOf();
  const waiting = [row("web", { asks: [ask("q", 1000)] })];
  deck.update(data(waiting), NOW);
  const [card] = deck.node.byClass("ask");
  card.byTag("TEXTAREA")[0].value = "yes";
  card.byTag("FORM")[0].dispatch("submit");
  await settled();
  assert.deepEqual([sent[0].path, sent[0].value], ["/sessions/web/orders", "yes"]);
  assert.equal(buttonNamed(deck.node, "Answer") !== null, true);
  deck.update(data([row("web")]), NOW);
  assert.equal(deck.node.byClass("ask").length, 0);
  assert.match(read(deck.node), /Nothing waits for you\./u);
});

test("deck: while the daemon does not answer, what is shown says how old it is", () => {
  const { deck } = deckOf();
  deck.update(data([row("web")]), NOW);
  const banner = () => deck.node.byClass("notice")[0];
  assert.equal(banner().hidden, true);
  deck.update(data([row("web")], { failure: "no", sessionsAt: Date.now() - 120_000 }), NOW);
  assert.equal(banner().hidden, false);
  assert.match(banner().textContent, /^⚠ Not connected\. Shown as read 2 m ago\.$/u);
  assert.match(deck.node.className, /\bstale\b/u);
  deck.update(data([row("web")], { lost: { until: Date.now() + 5000 }, sessionsAt: Date.now() - 120_000 }), NOW);
  assert.match(banner().textContent, /retrying in \d s\. Shown as read 2 m ago\./u);
  deck.update(data([row("web")]), NOW);
  assert.equal(banner().hidden, true);
  assert.doesNotMatch(deck.node.className, /\bstale\b/u);
  deck.stop();
});

test("deck: a team's plan line is the fullest window of its account", () => {
  const overview = { accounts: [{ name: "work", windows: [{ pct: 12 }, { pct: 41.4 }] }] };
  assert.equal(useText({ profile: "work" }, overview), "work 41%");
  assert.equal(useText({ profile: "side", tier: "T2" }, overview), "side · T2");
  assert.equal(useText({}, null), "");
});
