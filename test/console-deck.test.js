// The deck: one inbox, the longest wait first, one card per team with what it last said and what
// it chose without you, and the age of everything shown when the daemon does not answer.

import assert from "node:assert/strict";
import test from "node:test";

import { createDeck, inbox, machineBody, roomText, teamsOf, useText } from "../rust/assets/app/pages/deck.js";
import { createApi } from "../rust/assets/app/api.js";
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
const here = (teams) => ({ id: "m1", label: "studio", me: true, up: true, seen_ms: NOW, is: { api: 1, teams } });
/** Another machine as `GET machines` lists it: each of its teams says where it is. */
const there = (label, teams, extra = {}) => {
  const one = { id: `id-${label}`, label, me: false, up: true, seen_ms: NOW, ...extra };
  const at = { id: one.id, label, up: one.up, seen_ms: one.seen_ms };
  return { ...one, is: { api: 1, version: "0.8.0", teams: teams.map((team) => ({ ...team, at })) } };
};
const data = (teams, extra = {}, others = []) => ({
  machines: { api: 1, machines: [here(teams), ...others] },
  overview: null,
  lost: null,
  failure: null,
  machinesAt: NOW,
  ...extra,
});

/** A deck over an API that records what it is sent. */
function deckOf() {
  const sent = [];
  const api = {
    at: () => api,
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
      row("a", { item: "Fix the webhook", status: "one test left", last: "Done the parser.", title: "Please fix" }),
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
      "idle: Fix the webhook: one test left",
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
  assert.equal(buttonNamed(deck.node, "Send answer") !== null, true);
  deck.update(data([row("web")]), NOW);
  assert.equal(deck.node.byClass("ask").length, 0);
  assert.match(read(deck.node), /Nothing waits for you\./u);
});

test("deck: while the daemon does not answer, what is shown says how old it is", () => {
  const { deck } = deckOf();
  deck.update(data([row("web")]), NOW);
  const banner = () => deck.node.byClass("notice")[0];
  assert.equal(banner().hidden, true);
  deck.update(data([row("web")], { failure: "no", machinesAt: Date.now() - 120_000 }), NOW);
  assert.equal(banner().hidden, false);
  assert.match(banner().textContent, /^⚠ Not connected\. Shown as read 2 m ago\.$/u);
  assert.match(deck.node.className, /\bstale\b/u);
  deck.update(data([row("web")], { lost: { until: Date.now() + 5000 }, machinesAt: Date.now() - 120_000 }), NOW);
  assert.match(banner().textContent, /retrying in \d s\. Shown as read 2 m ago\./u);
  deck.update(data([row("web")]), NOW);
  assert.equal(banner().hidden, true);
  assert.doesNotMatch(deck.node.className, /\bstale\b/u);
  deck.stop();
});

test("deck: a team's plan line is the fullest window of its account", () => {
  const overview = { accounts: [{ name: "work", windows: [{ pct: 12 }, { pct: 41.4 }] }] };
  assert.equal(useText({ opened: { profile: "work" } }, overview), "work 41%");
  assert.equal(useText({ opened: { profile: "side", tier: "T2" } }, overview), "side · T2");
  assert.equal(useText({ account: "work", opened: { profile: "side" } }, overview), "work 41%");
  assert.equal(useText({ opened: {} }, null), "");
});

test("deck: a team of another machine is on it, and its question is answered there", async () => {
  const calls = [];
  const fetchFn = async (url, init) => {
    const body = init.body ? JSON.parse(init.body) : {};
    calls.push([init.method, url.split("/__cdeck/api", 2)[1], body.value]);
    return { ok: true, status: 200, text: async () => '{"taken":true,"harnesses":[]}' };
  };
  const deck = createDeck({ api: createApi({ fetchFn, csrf: "c" }), open: async () => {} });
  const fw = row("fw", { asks: [ask("older", 5000)], state: "waiting" });
  const web = row("web", { asks: [ask("new", 1000)] });
  deck.update(data([web], {}, [there("lab", [fw])]), NOW);
  const cards = deck.node.byClass("ask");
  assert.equal(cards.length, 2);
  assert.match(read(cards[0]), /lab · fw/u);
  const links = deck.node.byClass("team-main").map((link) => link.getAttribute("href"));
  assert.deepEqual(links, ["#session/web", "#session/id-lab/fw"]);
  for (const card of cards) {
    card.byTag("TEXTAREA")[0].value = "yes";
    card.byTag("FORM")[0].dispatch("submit");
  }
  await settled();
  assert.deepEqual(
    calls.filter(([method]) => method === "POST"),
    [
      ["POST", "/at/id-lab/sessions/fw/orders", "yes"],
      ["POST", "/sessions/web/orders", "yes"],
    ],
  );
});

test("deck: a machine that is away keeps its teams with their age, and its questions are counted, not offered", () => {
  const { deck } = deckOf();
  const team = row("fw", { asks: [ask("q", 9_000_000)], state: "waiting" });
  const away = there("lab", [team], { up: false, seen_ms: NOW - 7_200_000 });
  deck.update(data([], {}, [away]), NOW);
  assert.equal(deck.node.byClass("ask").length, 0);
  assert.match(read(deck.node), /lab not reached last seen 2 h ago · 1 question waits there/u);
  const [card] = deck.node.byClass("team");
  assert.match(card.className, /\baway\b/u);
  assert.match(read(card), /lab · as it was 2 h ago/u);
  deck.update(data([], {}, [there("lab", [team])]), NOW);
  assert.equal(deck.node.byClass("ask").length, 1, "once it is back it can be answered");
  assert.doesNotMatch(card.className, /\baway\b/u);
});

test("deck: a machine says its room, that it is older, or that it was never reached; the unknown is left out", () => {
  const says = (one, api = 1) =>
    machineBody(one, api, NOW)
      .map((node) => node.textContent)
      .join("");
  const memory = { total: 64 * 2 ** 30, free: 12 * 2 ** 30 };
  const gpus = [{ name: "A6000", memory: { total: 48 * 2 ** 30, free: 9 * 2 ** 30 } }, { name: "Built in", shares: true }];
  const is = { api: 1, version: "0.8.0", load: 37.2, cores: 18, memory, disk: { total: 2 ** 40, free: 2 ** 39 }, gpus };
  const one = { ...there("lab", []), is };
  assert.equal(
    says(one),
    "● lab reached load 37, 18 cores, memory 12 of 64 GB free, disk 512 GB free, A6000 with 9 of 48 GB free, Built in",
  );
  assert.match(says(one, 2), /needs an update \(it runs 0\.8\.0\)$/u);
  assert.equal(says({ ...one, is: { api: 1, load: null, memory: null } }), "● lab reached reading…");
  assert.equal(says({ label: "new", up: false, seen_ms: null, is: null }), "○ new not reached not reached yet");
});

test("deck: a new session is started on the machine that is chosen, and its page is opened there", async () => {
  const calls = [];
  const started = { opened: {}, at: { id: "id-lab", label: "lab" }, note: "lab works without 1 commit" };
  const fetchFn = async (url, init) => {
    const path = url.split("/__cdeck/api", 2)[1];
    calls.push([init.method, path, init.body && JSON.parse(init.body)]);
    const reply = path === "/start" ? started : { harnesses: [{ id: "native" }] };
    return { ok: true, status: 200, text: async () => JSON.stringify(reply) };
  };
  const opened = [];
  const deck = createDeck({
    api: createApi({ fetchFn, csrf: "c" }),
    open: async (...page) => {
      opened.push(page);
    },
  });
  const others = [there("lab", [row("fw")]), there("gone", [], { up: false })];
  const seen = data([row("web")], {}, others);
  seen.machines.most_room = "id-lab";
  deck.update(seen, NOW);
  const [fold] = deck.node.byClass("start");
  fold.open = true;
  fold.dispatch("toggle");
  await settled();
  const [where] = fold.byTag("SELECT");
  assert.deepEqual(
    where.byTag("OPTION").map((option) => option.getAttribute("value")),
    ["any", "", "id-lab"],
    "one that is not reached cannot be chosen",
  );
  const folders = () =>
    fold
      .byTag("DATALIST")[0]
      .byTag("OPTION")
      .map((option) => option.getAttribute("value"));
  assert.equal(where.value, "any", "the machine with the most room is proposed");
  assert.deepEqual(folders(), ["/w/web", "/w/fw"]);
  where.value = "id-lab";
  where.dispatch("change");
  await settled();
  assert.deepEqual(folders(), ["/w/fw", "/w/web"], "that machine's folders come first");
  fold.byTag("INPUT")[0].value = "/w/fw";
  fold.byTag("TEXTAREA")[0].value = "go";
  fold.byTag("FORM")[0].dispatch("submit");
  await settled();
  const [start, say] = calls.filter(([method]) => method === "POST");
  assert.deepEqual([start[1], start[2].ground, start[2].at], ["/start", { is: "known", project: "/w/fw" }, "id-lab"]);
  assert.equal(say[1], `/at/id-lab/sessions/${start[2].id}/orders`, "the prompt goes to where the session is");
  assert.match(read(fold), /lab works without 1 commit/u);
  assert.equal(opened.length, 0, "the page stays until that was read");
  buttonNamed(fold, "Open the session").dispatch("click");
  await settled();
  assert.equal(opened[0][0], "session");
  assert.equal(opened[0][1], `id-lab/${start[2].id}`);
});

test("deck: a team that has no place yet says what it waits for, and a machine how many more it takes", () => {
  const { deck } = deckOf();
  const waits = (before) => {
    const team = row("web", { state: "queued" });
    team.now.before = before;
    deck.update(data([team]), NOW);
    return read(deck.node.byClass("team")[0]);
  };
  assert.match(waits(0), /starts when there is room/u);
  assert.match(waits(2), /starts when there is room, after 2 other teams/u);
  assert.equal(roomText({ room: 3 }), "room for 3 more teams");
  assert.equal(roomText({ room: 1 }), "room for 1 more team");
  assert.equal(roomText({ room: 0 }), "room for no more teams");
});
