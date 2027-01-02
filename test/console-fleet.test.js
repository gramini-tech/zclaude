// The Fleet page against a fake daemon: joining, letting a machine in, rules, removal and the
// browser deck, each by what it asks first and what it sends.

import assert from "node:assert/strict";
import test from "node:test";

import {
  acceptQuestion,
  ERASE_QUESTION,
  leaveQuestion,
  putOutQuestion,
  removeKeyQuestion,
  removeQuestion,
  removeServerQuestion,
  troubles,
} from "../rust/assets/app/pages/fleet.js";
import { buttonNamed, read } from "./console-dom.js";
import { alphabetical, boot, daemon, installFakeDocument, NOW, settled } from "./console-world.js";

installFakeDocument();

const HEADERS = { "content-type": "application/json", "x-cdeck-csrf": "csrf-value" };
const KNOCK = { id: "k-1", label: "laptop", digits: "482913", at_ms: NOW, until_ms: NOW + 900_000 };
const DESK = { id: "m-1", label: "desk", me: true, leads: true, up: true, is: { version: "1.0.0" }, note: null };
const SHED = { id: "m-2", label: "shed", me: false, up: false, seen_ms: NOW - 60_000, is: {}, note: null };

function fleetOf(world, fleet = {}, machines = [DESK, SHED]) {
  world.answers.fleet = {
    id: "f-1",
    name: "home",
    me: "m-1",
    machines: machines.length,
    knocks: [],
    copy: null,
    has_passphrase: false,
    ...fleet,
  };
  world.answers.machines = { machines };
}

async function opened(world, options = {}) {
  const page = boot(world, { hash: "#fleet", ...options });
  await page.app.start();
  return page;
}

/** The fleet's copy at a browser deck, and in Google Drive. */
const AT_DECK = { at: "cloud", called: "Firestore", address: "deck.example.com", email: "me@example.com", kept_ms: NOW, fault: null };
const IN_DRIVE = { at: "drive", called: "Google Drive", email: "me@example.com", kept_ms: NOW, fault: null };

/** The part of the page under this heading, the innermost that has it. */
const part = (main, title) =>
  main.byTag("section").findLast((one) => one.byTag("h2").some((head) => head.textContent === title));

/** Each write as "METHOD path" with its body. */
const sent = (world) => world.writes().map((call) => [`${call.method} ${call.path}`, call.body]);

/** Fill the form that has a button of this name, by the order of its fields, and send it. */
async function fill(main, submit, ...values) {
  const form = main.byTag("form").find((one) => one.byTag("button").some((b) => b.textContent === submit));
  for (const [at, value] of values.entries()) {
    const field = form.byTag("input")[at];
    field.value = value;
    field.dispatch("input");
  }
  form.dispatch("submit");
  await settled();
}

async function press(main, name) {
  buttonNamed(main, name).click();
  await settled();
}

test("the page shows every machine with its state, and every account once", async () => {
  const world = daemon();
  fleetOf(world);
  const { main } = await opened(world);
  assert.deepEqual(world.reads().toSorted(alphabetical), ["/fleet", "/machines", "/profiles"]);
  const text = read(main);
  assert.match(text, /^Fleet fleet home machines 2 leads desk/u);
  assert.match(text, /desk \(leads, this one\) reached/u);
  assert.match(text, /shed last seen/u);
  assert.match(text, /Signed in once, on any machine, for all of them\. .*work/u);
});

test("a machine that asks is let in only after a question with its name and digits; a refusal needs none", async () => {
  const world = daemon();
  fleetOf(world, { knocks: [KNOCK] });
  let isSure = false;
  const { main, questions } = await opened(world, { confirm: () => isSure });
  assert.match(read(main), /laptop asks to join home\. Its screen has to show 482 913/u);
  await press(main, "Accept");
  assert.deepEqual(questions, [acceptQuestion(KNOCK)]);
  assert.match(questions[0], /every login and key/u);
  assert.equal(world.writes().length, 0, "declined, so nothing is sent");

  isSure = true;
  await press(main, "Accept");
  await press(main, "Refuse");
  assert.deepEqual(sent(world), [
    ["POST fleet/knocks/k-1", { accept: true }],
    ["POST fleet/knocks/k-1", { accept: false }],
  ]);
  assert.deepEqual(world.writes()[0].headers, HEADERS);
  assert.equal(questions.length, 2);
});

test("the machine that asks is told on the pages that lead sessions too", async () => {
  const world = daemon();
  fleetOf(world, { knocks: [KNOCK] });
  const { app, main } = await opened(world, { hash: "#overview" });
  assert.match(read(main), /laptop asks to join home/u);
  await app.followHash("#stats");
  assert.doesNotMatch(read(main), /laptop asks/u);
});

test("a machine that is alone joins by name; it is in when the person has compared the digits", async () => {
  const world = daemon();
  fleetOf(world, { name: "" }, [DESK]);
  const { app, main } = await opened(world);
  assert.match(read(main), /this one alone/u);
  assert.equal(buttonNamed(main, "Leave the fleet"), null);
  await fill(main, "Join or begin", " home ", "");
  assert.deepEqual(sent(world), [["POST fleet/join", { name: "home", at: "" }]]);

  world.answers.fleet.joining = { fleet: "home", host: "shed", digits: "482913", stage: "asks", confirm: true };
  await app.store.handle({ kind: "fleet" });
  assert.match(read(main), /shed shows a machine that asks to join, with six digits\. Here they are 482 913\./u);
  await press(main, "They differ");
  await press(main, "They are the same");
  assert.deepEqual(sent(world).slice(1), [
    ["POST fleet/confirm", { yes: false }],
    ["POST fleet/confirm", { yes: true }],
  ]);

  world.answers.fleet.joining = { fleet: "home", host: "shed", digits: null, stage: "failed", why: "nobody answered" };
  await app.store.handle({ kind: "fleet" });
  assert.match(read(main), /Not joined: nobody answered\./u);
});

test("a rule for a machine is written in place, and kept in the form when the daemon refuses it", async () => {
  const world = daemon();
  fleetOf(world);
  const { main } = await opened(world);
  const rules = () => main.byTag("button").filter((one) => one.textContent === "Rule");
  rules()[1].click();
  world.refuse["POST fleet/note"] = [500, { error: "The disk is full." }];
  await fill(main, "Save", "nothing heavy in the daytime");
  assert.deepEqual(sent(world), [
    ["POST fleet/note", { machine: "m-2", text: "nothing heavy in the daytime", shared: false }],
  ]);
  assert.match(read(main), /The disk is full\./u);
  assert.ok(buttonNamed(main, "Save"), "the words are not lost");
  delete world.refuse["POST fleet/note"];
  await fill(main, "Save", "nothing heavy in the daytime");
  assert.equal(buttonNamed(main, "Save"), null);
});

test("taking a machine out asks first, and then for a new sign-in to Google with another passphrase", async () => {
  const world = daemon();
  fleetOf(world, { copy: AT_DECK, has_passphrase: true });
  const { main, questions } = await opened(world);
  assert.match(read(main), /Google account me@example\.com/u);
  await press(main, "Remove");
  assert.deepEqual(questions, [removeQuestion("shed")]);
  assert.deepEqual(sent(world)[0], ["POST fleet/remove", { name: "m-2" }]);
  world.answers["POST fleet/cloud"] = { state: "waiting", startedAtMs: 5 };
  await fill(main, "Sign in to Google", "four plain words here");
  assert.deepEqual(sent(world)[1], [
    "POST fleet/cloud",
    { step: "start", passphrase: "four plain words here", anew: true },
  ]);
});

test("a sign-in to Google that has ended is made again without another passphrase", async () => {
  const world = daemon();
  const copy = { ...AT_DECK, fault: "the sign-in to Google has ended", has_ended: true };
  fleetOf(world, { copy, has_passphrase: true });
  const { app, main } = await opened(world);
  assert.match(read(main), /Nothing new is kept in Firestore for me@example\.com: the sign-in to Google has ended\./u);
  world.answers["POST fleet/cloud"] = { state: "waiting", startedAtMs: 5 };
  await fill(main, "Sign in to Google");
  assert.deepEqual(sent(world), [["POST fleet/cloud", { step: "start" }]]);

  // Another page, or this one loaded again, shows the sign-in that waits.
  world.answers.fleet.signing = { state: "waiting", url: "https://accounts.example/x", startedAtMs: 5, result: null };
  const again = await opened(world);
  assert.ok(again.main.byTag("a").some((one) => one.getAttribute("href") === "https://accounts.example/x"));
  await app.store.handle({ kind: "fleet" });
  assert.match(read(part(main, "Browser deck")), /Cancel/u);
});

test("Google is signed in to with the page's link, a pasted code, or not at all; signing out can erase", async () => {
  const world = daemon();
  fleetOf(world);
  const { app, main, questions } = await opened(world);
  world.answers["POST fleet/drive"] = { state: "waiting", startedAtMs: 5 };
  await fill(part(main, "Copy in Google Drive"), "Sign in to Google", "four plain words here");
  assert.deepEqual(sent(world), [["POST fleet/drive", { step: "start", passphrase: "four plain words here" }]]);
  world.answers.fleet.signing = { state: "waiting", url: "https://accounts.example/x", startedAtMs: 5, result: null };
  await app.store.handle({ kind: "fleet" });
  const link = main.byTag("a").find((one) => one.getAttribute("href") === "https://accounts.example/x");
  assert.equal(link.getAttribute("rel"), "noopener noreferrer");

  world.answers.fleet.signing = {
    state: "done",
    url: null,
    startedAtMs: 5,
    result: { ok: false, why: "that Google account was not chosen", fix: "Choose it again." },
  };
  await app.store.handle({ kind: "fleet" });
  assert.match(read(main), /that Google account was not chosen\. Choose it again\./u);

  Object.assign(world.answers.fleet, { signing: null, copy: { ...IN_DRIVE, kept_ms: null, fault: "full" } });
  await app.store.handle({ kind: "fleet" });
  assert.match(read(main), /Not kept there: full\./u);
  await press(main, "Sign out");
  await press(main, "Sign out and erase");
  assert.deepEqual(questions, [ERASE_QUESTION]);
  assert.deepEqual(sent(world).slice(1), [
    ["POST fleet/drive", { step: "out", erase: false }],
    ["POST fleet/drive", { step: "out", erase: true }],
  ]);
});

test("a browser deck is signed in to with its address, and then has the copy in place of Drive", async () => {
  const world = daemon();
  fleetOf(world);
  const { app, main } = await opened(world);
  world.answers["POST fleet/cloud"] = { state: "waiting", startedAtMs: 5 };
  await fill(part(main, "Browser deck"), "Sign in to Google", "deck.example.com", "four plain words here");
  const start = { step: "start", address: "deck.example.com", passphrase: "four plain words here" };
  assert.deepEqual(sent(world), [["POST fleet/cloud", start]]);
  world.answers.fleet.signing = { state: "waiting", url: "https://accounts.example/x", startedAtMs: 5, result: null };
  await app.store.handle({ kind: "fleet" });
  assert.match(read(part(main, "Browser deck")), /Cancel/u);
  assert.doesNotMatch(read(part(main, "Copy in Google Drive")), /Cancel/u);

  Object.assign(world.answers.fleet, { signing: null, copy: AT_DECK, has_passphrase: true });
  await app.store.handle({ kind: "fleet" });
  assert.equal(part(main, "Copy in Google Drive"), undefined);
  assert.match(read(part(main, "Browser deck")), /deck\.example\.com/u);
});

test("a key for codes counts once its digits were typed; a browser is put out after a question", async () => {
  const world = daemon();
  const browsers = { browsers: [], has_code: false, closed_until_ms: null };
  fleetOf(world, { copy: AT_DECK, has_passphrase: true, browsers, relay: { up: true, since_ms: NOW, fault: null } });
  const { app, main, questions } = await opened(world);
  assert.match(read(main), /No browser can be let in before/u);
  world.answers["POST fleet/code"] = { key: "ABCD", svg: "<svg/>", text: "", link: "" };
  await press(main, "Make the key for codes");
  assert.match(main.byTag("img")[0].getAttribute("src"), /^data:image\/svg\+xml,%3Csvg/u);
  browsers.has_code = true;
  await fill(main, "Keep this key", "123456");
  assert.doesNotMatch(read(main), /ABCD/u);

  browsers.browsers.push({ id: "aa", called: "Safari on iPhone", since_ms: NOW, until_ms: null });
  browsers.closed_until_ms = NOW + 60_000;
  await app.store.handle({ kind: "fleet" });
  assert.match(read(main), /Five wrong codes/u);
  await press(main, "Let new browsers in again");
  world.answers["POST browsers/remove"] = { removed: "Safari on iPhone" };
  await press(main, "Put out");
  assert.deepEqual(questions, [putOutQuestion("Safari on iPhone")]);
  assert.deepEqual(sent(world), [
    ["POST fleet/code", {}],
    ["POST fleet/code", { key: "ABCD", code: "123456" }],
    ["POST browsers/open", {}],
    ["POST browsers/remove", { browser: "aa" }],
  ]);
});

test("a machine alone picks a fleet up from Google with its passphrase, and says when it is the wrong one", async () => {
  const world = daemon();
  fleetOf(world, { name: "" }, [DESK]);
  const { app, main } = await opened(world);
  world.answers["POST fleet/pick"] = { state: "waiting", startedAtMs: 9 };
  await fill(main, "Sign in to Google", "deck.example.com");
  assert.deepEqual(sent(world), [["POST fleet/pick", { step: "start", address: "deck.example.com" }]]);
  const fleets = [
    { id: "f-9", name: "home", can_be_picked: true },
    { id: "f-8", name: "old", can_be_picked: false },
  ];
  world.answers.fleet.signing = { state: "done", url: null, startedAtMs: 9, result: { ok: true, fleets } };
  await app.store.handle({ kind: "fleet" });
  assert.match(read(main), /old has no passphrase, so only its machines open it\./u);
  world.refuse["POST fleet/pick"] = [400, { error: "That passphrase does not open it." }];
  await fill(main, "Pick up home", "wrong words");
  assert.deepEqual(sent(world)[1], ["POST fleet/pick", { step: "take", fleet: "f-9", passphrase: "wrong words" }]);
  assert.match(read(main), /That passphrase does not open it\./u);
});

test("a key is kept unseen and removed after a question, and a value that was refused is not lost", async () => {
  const world = daemon();
  fleetOf(world, { keys: ["MAPS_KEY"] });
  const { main, questions } = await opened(world);
  world.refuse["POST fleet/key"] = [400, { error: "PATH decides how the programs themselves run, so it is no key." }];
  await fill(main, "Keep the key", "PATH", "invented");
  assert.match(read(main), /it is no key\./u);
  delete world.refuse["POST fleet/key"];
  const form = main.byTag("form").find((one) => one.byTag("button").some((b) => b.textContent === "Keep the key"));
  assert.equal(form.byTag("input")[1].getAttribute("type"), "password");
  await fill(main, "Keep the key", " GH_TOKEN ", "invented");
  const row = main.byTag("tr").find((one) => read(one).startsWith("MAPS_KEY"));
  await press(row, "Remove");
  assert.deepEqual(questions, [removeKeyQuestion("MAPS_KEY")]);
  assert.deepEqual(sent(world), [
    ["POST fleet/key", { name: "PATH", value: "invented" }],
    ["POST fleet/key", { name: "GH_TOKEN", value: "invented" }],
    ["POST fleet/key", { name: "MAPS_KEY" }],
  ]);
});

test("an MCP server is added by its address, signed in to on the page, and removed after a question", async () => {
  const world = daemon();
  const url = "https://notes.example/mcp";
  const notes = { name: "notes", is: url, url, signed: false, flow: null };
  const db = { name: "db", is: "db --all", url: null, signed: null, flow: null };
  fleetOf(world, { servers: [db, notes] });
  const { app, main, questions } = await opened(world);
  assert.match(read(main), /db db --all runs on the machine/u);
  await fill(main, "Add the server", "maps", "https://maps.example/mcp");
  const row = () => main.byTag("tr").find((one) => read(one).startsWith("notes"));
  await press(row(), "Sign in");
  notes.flow = { state: "waiting", url: "https://notes.example/sign-in", startedAtMs: 5, result: null };
  await app.store.handle({ kind: "mcp" });
  assert.ok(row().byTag("a").some((one) => one.getAttribute("href") === "https://notes.example/sign-in"));
  Object.assign(notes, { signed: true, flow: { state: "done", result: { ok: true } } });
  await app.store.handle({ kind: "mcp" });
  assert.match(read(row()), /signed in/u);
  await press(row(), "Remove");
  assert.deepEqual(questions, [removeServerQuestion("notes")]);
  assert.deepEqual(sent(world), [
    ["POST fleet/server", { name: "maps", url: "https://maps.example/mcp" }],
    ["POST mcp/login", { step: "start", url }],
    ["POST fleet/server", { name: "notes" }],
  ]);
});

test("leaving asks first by the fleet's name", async () => {
  const world = daemon();
  fleetOf(world);
  world.answers["POST fleet/leave"] = { left: "home", told: 1 };
  const { main, questions } = await opened(world);
  await press(main, "Leave the fleet");
  assert.deepEqual(questions, [leaveQuestion("home")]);
  assert.deepEqual(sent(world), [["POST fleet/leave", {}]]);
});

test("every trouble is one sentence, and what a removed machine still knows is named without the logins", () => {
  assert.deepEqual(troubles({}), []);
  const said = troubles({
    fault: "The store is damaged.",
    waiting: 2,
    files: { wants: 3, bytes: 3 * 2 ** 20, beside: [{ name: "CLAUDE.md", of: "shed", file: "CLAUDE.shed.md" }] },
    known_outside: [
      { what: "login/work", by: "attic" },
      { what: "key/zk", by: "attic" },
    ],
  });
  assert.deepEqual(said, [
    "The store is damaged.",
    "Changes made here wait for the machine that leads.",
    "On their way here: 3 shared files, 3 MB.",
    "CLAUDE.md was changed on two machines. What shed had is in ~/.claude/CLAUDE.shed.md.",
    "attic was taken out and still knows key/zk. Replace them.",
  ]);
});
