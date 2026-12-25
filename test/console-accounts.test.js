// The account pages of the console against a fake daemon: the lock toggle and
// what each kind of lock says, the add stepper, signing in over the daemon's
// flow, and the profile page's sign out and pin.

import assert from "node:assert/strict";
import test from "node:test";

import { clock } from "../rust/assets/app/format.js";
import { durations, forMs, lockBody, lockText, unlockQuestion, untilTomorrow } from "../rust/assets/app/pages/lock.js";
import { addBody, stepOf } from "../rust/assets/app/pages/add.js";
import { refusal } from "../rust/assets/app/pages/login-panel.js";
import { signOutQuestion } from "../rust/assets/app/pages/profile-detail.js";
import { buttonNamed, read } from "./console-dom.js";
import { boot, daemon, installFakeDocument, NOW, settled, WORK } from "./console-world.js";

installFakeDocument();

const HOUR = 3_600_000;
// The address a person types for a server on the LAN: plain HTTP, which is what the stepper must send.
// eslint-disable-next-line unicorn/prefer-https
const SERVER = "http://ml.lan:8003";
const HEADERS = { "content-type": "application/json", "x-cdeck-csrf": "csrf-value" };
const card = (main, name) => main.byTag("article").find((one) => read(one).startsWith(name));
const accountsOf = (world, accounts) => {
  world.answers.overview.accounts = accounts;
};

test("each kind of lock says who set it, why, and when it ends", () => {
  const until = NOW + HOUR;
  const at = `${clock(until)} (in 1h 0m)`;
  assert.equal(lockText(null, NOW), "");
  assert.equal(
    lockText({ source: "manual", until, why: "Claude Desktop work" }, NOW),
    `Locked by you (Claude Desktop work), until ${at}.`,
  );
  assert.equal(lockText({ source: "manual", until: null, why: null }, NOW), "Locked by you, until you unlock it.");
  assert.equal(
    lockText({ source: "auth", until: null, why: "login expired" }, NOW),
    "Locked: login expired. It comes back when it is signed in again.",
  );
  assert.equal(
    lockText({ source: "auth", until: null, why: null }, NOW),
    "Locked: login expired. It comes back when it is signed in again.",
  );
  assert.equal(
    lockText({ source: "penalty", until, why: "rate limited by Anthropic" }, NOW),
    `Sitting out after errors until ${at}: rate limited by Anthropic.`,
  );
  assert.equal(
    lockText({ source: "quarantine", until: null, why: "the renewal was refused" }, NOW),
    "Quarantined: the renewal was refused. It comes back when it is signed in again.",
  );
  assert.equal(
    unlockQuestion("work"),
    'Unlock "work"? It goes back into contention, and new work can be placed on it.',
  );
});

test("a lock's duration is an hour count, tomorrow morning at six, or nothing; a blank note is not sent", () => {
  assert.equal(forMs("forever", NOW), null);
  assert.equal(forMs("1h", NOW), HOUR);
  assert.equal(forMs("4h", NOW), 4 * HOUR);
  const morning = new Date(NOW + untilTomorrow(NOW));
  assert.deepEqual([morning.getDate(), morning.getHours(), morning.getMinutes()], [21, 6, 0]);
  assert.deepEqual(
    durations(NOW).map(([value]) => value),
    ["forever", "1h", "4h", "tomorrow"],
  );
  assert.deepEqual(lockBody("forever", "  ", NOW), {});
  assert.deepEqual(lockBody("4h", " desktop ", NOW), { forMs: 4 * HOUR, why: "desktop" });
});

test("an account is locked from its card with a duration and a note, and unlocked after a question naming it", async () => {
  const world = daemon();
  accountsOf(world, [
    { name: "work", plan: "Max", sessions: 0, windows: [], locked: null },
    {
      name: "side",
      plan: "Pro",
      sessions: 0,
      windows: [],
      locked: { source: "auth", until: null, why: "login expired" },
    },
  ]);
  world.answers["POST profiles/work/lock"] = { name: "work", locked: true, until: NOW + 4 * HOUR, why: "desktop" };
  world.answers["DELETE profiles/work/lock"] = { name: "work", locked: false };
  const asked = [];
  const { app, main } = boot(world, {
    confirm: (question) => {
      asked.push(question);
      return true;
    },
  });
  await app.start();
  assert.match(
    read(card(main, "side")),
    /locked .*Locked: login expired\. It comes back when it is signed in again\./u,
  );
  assert.equal(buttonNamed(card(main, "side"), "Lock"), null, "a lock cdeck set is not the person's to toggle");
  assert.equal(buttonNamed(card(main, "side"), "Unlock"), null);

  buttonNamed(card(main, "work"), "Lock").click();
  const form = card(main, "work").byTag("form")[0];
  form.byTag("select")[0].value = "4h";
  form.byTag("select")[0].dispatch("change");
  form.byTag("input")[0].value = "desktop";
  form.byTag("input")[0].dispatch("input");
  accountsOf(world, [
    {
      name: "work",
      plan: "Max",
      sessions: 0,
      windows: [],
      locked: { source: "manual", until: NOW + 4 * HOUR, why: "desktop" },
    },
  ]);
  form.dispatch("submit");
  await settled();
  const [lock] = world.writes();
  assert.equal(lock.method, "POST");
  assert.equal(lock.path, "profiles/work/lock");
  assert.deepEqual(lock.body, { forMs: 4 * HOUR, why: "desktop" });
  assert.deepEqual(lock.headers, HEADERS);
  assert.match(read(main), new RegExp(`work is locked until ${clock(NOW + 4 * HOUR)}\\.`, "u"));
  assert.match(read(card(main, "work")), /Locked by you \(desktop\), until /u);

  buttonNamed(card(main, "work"), "Unlock").click();
  await settled();
  assert.deepEqual(asked, [unlockQuestion("work")]);
  const unlock = world.writes().at(-1);
  assert.equal(unlock.method, "DELETE");
  assert.equal(unlock.path, "profiles/work/lock");
  assert.deepEqual(unlock.headers, HEADERS);
  assert.match(read(main), /Unlocked work\./u);
});

test("an unlock that is declined sends nothing; a lock the daemon refuses is reported with its reason", async () => {
  const world = daemon();
  accountsOf(world, [
    { name: "work", sessions: 0, windows: [], locked: { source: "manual", until: null, why: null } },
    { name: "spare", sessions: 0, windows: [], locked: null },
  ]);
  const { app, main } = boot(world, { confirm: () => false });
  await app.start();
  buttonNamed(card(main, "work"), "Unlock").click();
  await settled();
  assert.equal(world.writes().length, 0);

  world.refuse["POST profiles/spare/lock"] = [
    409,
    { error: '"spare" has no login to lock.', hint: "Sign it in first." },
  ];
  buttonNamed(card(main, "spare"), "Lock").click();
  card(main, "spare").byTag("form")[0].dispatch("submit");
  await settled();
  assert.deepEqual(world.writes()[0].body, {});
  assert.match(read(main), /"spare" has no login to lock\. Sign it in first\./u);
});

test("the profiles list marks a locked profile, and the profile's page offers the same toggle", async () => {
  const world = daemon();
  world.answers.profiles = [{ ...WORK, locked: { source: "manual", until: null, why: "web work" } }];
  world.answers["profiles/work"] = { ...WORK, binding: { state: "bound" } };
  const { app, main } = boot(world, { hash: "#profiles" });
  await app.start();
  assert.match(read(main), /work \u{1F512} Anthropic/u);
  await app.followHash("#profile/work");
  assert.match(read(main), /Locked by you \(web work\), until you unlock it\./u);
  assert.ok(buttonNamed(main, "Unlock"));
});

test("a profile is added as a stepper: provider, details, the daemon's sign-in, the bound account, done", async () => {
  const world = daemon();
  const acme = { name: "acme", provider: "anthropic", account: "signed out", signedIn: false, dir: "/p/acme" };
  world.answers.profiles = [WORK, acme];
  world.answers["POST profiles"] = { profile: acme, linked: { linked: [], absent: [] } };
  world.answers["profiles/acme/login"] = { name: "acme", signedIn: false, binding: { state: "unbound" }, flow: null };
  world.answers["POST profiles/acme/login"] = { state: "waiting", startedAtMs: 111 };
  const { app, main, location } = boot(world, { hash: "#add" });
  await app.start();
  assert.match(
    read(main),
    /^Add a profile All profiles 1\. Provider 2\. Details 3\. Sign in 4\. Confirm 5\. Done An Anthropic account/u,
  );
  const cards = main.byTag("article");
  assert.equal(cards.length, 5, "the ones the daemon features; the rest are searched for");
  buttonNamed(cards[0], "Choose").click();
  assert.equal(main.byClass("active")[0].textContent, "2. Details");
  const form = main.byTag("form")[0];
  const [name] = form.byTag("input");
  name.value = "acme";
  name.dispatch("input");
  form.dispatch("submit");
  await settled();
  const [added] = world.writes();
  assert.equal(added.path, "profiles");
  assert.deepEqual(added.body, {
    name: "acme",
    provider: "anthropic",
    share: { config: true, history: true },
    mcp: false,
    trust: true,
  });
  assert.deepEqual(added.headers, HEADERS);
  assert.equal(location.hash, "#add/acme");
  assert.equal(main.byClass("active")[0].textContent, "3. Sign in");

  main.byTag("form")[0].dispatch("submit");
  await settled();
  const start = world.writes().at(-1);
  assert.equal(start.path, "profiles/acme/login");
  assert.deepEqual(start.body, { step: "start", email: "", sso: false });
  world.answers["profiles/acme/login"] = {
    name: "acme",
    signedIn: false,
    binding: { state: "unbound" },
    flow: { state: "waiting", url: "https://claude.ai/oauth/authorize?x=1", startedAtMs: 111, result: null },
  };
  await app.store.handle({ kind: "profiles", login: "waiting" });
  const link = main.byTag("a").find((one) => one.textContent === "Open the sign-in page");
  assert.equal(link.getAttribute("href"), "https://claude.ai/oauth/authorize?x=1");
  assert.equal(link.getAttribute("rel"), "noopener noreferrer");
  const code = main.byTag("form")[0];
  code.byTag("input")[0].value = "abc#def";
  code.byTag("input")[0].dispatch("input");
  code.dispatch("submit");
  await settled();
  const pasted = world.writes().at(-1);
  assert.deepEqual(pasted.body, { step: "code", code: "abc#def" });
  assert.deepEqual(pasted.headers, HEADERS);

  world.answers["profiles/acme/login"] = {
    name: "acme",
    signedIn: true,
    binding: { state: "bound", boundTo: "acme@example.com (Acme)", signedInAs: "acme@example.com (Acme)" },
    flow: { state: "done", url: null, startedAtMs: 111, result: { ok: true, as: "acme@example.com", bound: true } },
  };
  await app.store.handle({ kind: "profiles", login: "done" });
  assert.equal(main.byClass("active")[0].textContent, "4. Confirm");
  assert.match(read(main), /Signed in as acme@example\.com \(Acme\) Bound to acme@example\.com \(Acme\)/u);
  buttonNamed(main, "Finish").click();
  assert.equal(main.byClass("active")[0].textContent, "5. Done");
  assert.match(read(main), /Added "acme"\./u);
});

test("a sign-in the daemon refused says why and offers another try; a cancel and an unfinished profile's removal are asked first", async () => {
  const world = daemon();
  const acme = { name: "acme", provider: "anthropic", account: "signed out", signedIn: false, dir: "/p/acme" };
  world.answers.profiles = [WORK, acme];
  world.answers["POST profiles/acme/login"] = { state: "waiting", startedAtMs: 7 };
  world.answers["profiles/acme/login"] = { name: "acme", signedIn: false, binding: { state: "unbound" }, flow: null };
  const questions = [];
  const { app, main } = boot(world, {
    hash: "#add/acme",
    confirm: (question) => {
      questions.push(question);
      return false;
    },
  });
  await app.start();
  main.byTag("form")[0].dispatch("submit");
  await settled();
  const result = {
    ok: false,
    why: 'acme@example.com (Acme) is already "work"',
    fix: 'Sign in as the other account, or remove "work" first.',
    restored: true,
    hadLogin: false,
  };
  world.answers["profiles/acme/login"] = {
    name: "acme",
    signedIn: false,
    binding: { state: "unbound" },
    flow: { state: "done", url: null, startedAtMs: 7, result },
  };
  await app.store.handle({ kind: "profiles" });
  assert.match(
    read(main),
    /Refused: acme@example\.com \(Acme\) is already "work"\. Sign in as the other account, or remove "work" first\. The profile is signed out, as it was\./u,
  );
  assert.ok(buttonNamed(main, "Try again"));
  assert.match(refusal({ ...result, restored: false }), /could not be put back/u);
  assert.match(refusal({ ...result, hadLogin: true }), /still holds the login it had/u);

  buttonNamed(main, "Remove this unfinished profile").click();
  assert.deepEqual(questions, ['Remove "acme"? It was just created and is not signed in.']);
  assert.equal(world.writes().filter((call) => call.method === "DELETE").length, 0);

  world.answers["profiles/acme/login"].flow = { state: "waiting", url: null, startedAtMs: 8, result: null };
  await app.store.handle({ kind: "profiles" });
  buttonNamed(main, "Cancel the sign-in").click();
  await settled();
  assert.equal(world.writes().at(-1).path, "profiles/acme/login");
  assert.deepEqual(world.writes().at(-1).body, { step: "cancel" });
});

test("a Z.ai profile takes a key the daemon checks; a refused key is shown beside the form and nothing is kept", async () => {
  const world = daemon();
  const zk = { name: "zk", provider: "zai", account: "signed out", signedIn: false, dir: "/p/zk" };
  world.answers.profiles = [WORK, zk];
  world.answers["profiles/zk/login"] = {
    name: "zk",
    signedIn: false,
    holds: "key",
    key: null,
    binding: null,
    flow: null,
  };
  world.refuse["POST profiles/zk/login"] = [
    400,
    { error: "Z.ai rejected that key (HTTP 401).", hint: "Copy a coding-plan key from the key page." },
  ];
  const { app, main } = boot(world, { hash: "#add/zk" });
  await app.start();
  assert.equal(main.byClass("active")[0].textContent, "3. Sign in");
  const form = main.byTag("form")[0];
  assert.equal(form.byTag("input")[0].getAttribute("type"), "password", "a key is not shown as it is typed");
  form.byTag("input")[0].value = "id.secret-secret-secret";
  form.byTag("input")[0].dispatch("input");
  form.dispatch("submit");
  await settled();
  const sent = world.writes()[0];
  assert.deepEqual(sent.body, { key: { apiKey: "id.secret-secret-secret", source: "console" }, check: true });
  assert.deepEqual(sent.headers, HEADERS);
  assert.match(read(main), /Z\.ai rejected that key \(HTTP 401\)\. Copy a coding-plan key from the key page\./u);
  assert.equal(main.byClass("active")[0].textContent, "3. Sign in");

  delete world.refuse["POST profiles/zk/login"];
  world.answers["profiles/zk/login"] = {
    name: "zk",
    signedIn: true,
    holds: "key",
    key: { source: "console", email: null },
    flow: null,
  };
  main.byTag("form")[0].dispatch("submit");
  await settled();
  assert.equal(main.byClass("active")[0].textContent, "4. Confirm");
  assert.match(read(main), /Key from console/u);
});

test("a server of your own is added with its address and class from the drivers' cards, and is done without a sign-in; a refused name stays on the form", async () => {
  const world = daemon();
  // The listing row (flat, as `account list --json` gives it) and the record the add replies with (version 2).
  const ml = {
    name: "ml",
    provider: "local",
    url: SERVER,
    model: { id: "qwen", tools: true },
    standIn: "T3",
    network: "lan",
  };
  const record = {
    name: "ml",
    provider: "local",
    server: { url: SERVER, network: "lan", model: { id: "qwen", tools: true }, standIn: "T3" },
  };
  world.answers.profiles = [WORK, ml];
  world.refuse["POST profiles"] = [400, { error: '"claude" is reserved.', hint: "Reserved names: claude, auto." }];
  const { app, main } = boot(world, { hash: "#add" });
  await app.start();
  const cards = main.byTag("article");
  assert.deepEqual(
    cards.slice(0, 3).map((card) => card.byTag("h3")[0].textContent),
    ["An Anthropic account", "A Z.ai GLM Coding Plan", "A model server of your own (vLLM)"],
    "the cards are what the drivers say of themselves",
  );
  buttonNamed(cards[2], "Choose").click();
  const form = main.byTag("form")[0];
  const [name, address, model] = form.byTag("input");
  for (const [field, value] of [
    [name, "claude"],
    [address, "ml.lan:8003"],
    [model, ""],
  ]) {
    field.value = value;
    field.dispatch("input");
  }
  form.dispatch("submit");
  await settled();
  assert.deepEqual(world.writes()[0].body, {
    name: "claude",
    provider: "local",
    url: SERVER,
    model: null,
    standIn: "T3",
  });
  assert.match(read(main), /"claude" is reserved\. Reserved names: claude, auto\./u);
  assert.equal(main.byClass("active")[0].textContent, "2. Details");

  delete world.refuse["POST profiles"];
  world.answers["POST profiles"] = { profile: record, toolsDetail: "" };
  main.byTag("form")[0].byTag("input")[0].value = "ml";
  main.byTag("form")[0].byTag("input")[0].dispatch("input");
  main.byTag("form")[0].dispatch("submit");
  await settled();
  assert.equal(main.byClass("active")[0].textContent, "5. Done");
  assert.match(read(main), /Added "ml"\. Server http:\/\/ml\.lan:8003 Network lan Model qwen Stands in for T3/u);
});

test("the request and the step come from what is typed and what the daemon says of the profile", () => {
  const draft = { name: " acme ", share: "config", url: "", model: "", tier: "T2" };
  assert.deepEqual(addBody({ id: "zai" }, draft), {
    name: "acme",
    provider: "zai",
    share: { config: true, history: false },
    mcp: false,
    trust: true,
  });
  assert.equal(addBody({ id: "zai" }, { ...draft, share: "none" }).trust, false);
  assert.equal(
    addBody({ id: "local" }, { ...draft, url: "https://m.example:9", model: " q " }).url,
    "https://m.example:9",
  );
  const view = { finished: false, flowStarted: 5 };
  const profile = { provider: "anthropic" };
  assert.equal(stepOf({ profile: null, login: null, view }), 2);
  assert.equal(stepOf({ profile, login: { signedIn: false }, view }), 3);
  assert.equal(stepOf({ profile, login: { signedIn: true }, view }), 4);
  const running = { signedIn: true, flow: { state: "judging", startedAtMs: 5 } };
  assert.equal(stepOf({ profile, login: running, view }), 3);
  assert.equal(stepOf({ profile, login: { signedIn: true }, view: { ...view, finished: true } }), 5);
  assert.equal(stepOf({ profile: { provider: "local" }, login: null, view }), 5);
  const models = { provider: "openai", dir: null };
  assert.equal(stepOf({ profile: models, login: { holds: "key", signedIn: true }, view }), 5);
  assert.equal(stepOf({ profile: models, login: { holds: "subscription", signedIn: false }, view }), 3);
  assert.equal(stepOf({ profile: models, login: { holds: "command", signedIn: null }, view }), 5);
});

test("a profile is signed out after a question naming it, a folder is pinned to it", async () => {
  const world = daemon();
  const zk = { name: "zk", provider: "zai", signedIn: true, account: "Z.ai key" };
  world.answers.profiles = [WORK, zk];
  world.answers["profiles/zk"] = { name: "zk", provider: "zai", key: { source: "console" } };
  world.answers["profiles/zk/login"] = { name: "zk", signedIn: true, flow: null };
  world.answers["profiles/work"] = { ...WORK, dir: "/p/work", binding: { state: "bound" } };
  world.answers["profiles/work/login"] = { name: "work", signedIn: true, flow: null };
  const questions = [];
  const { app, main } = boot(world, {
    hash: "#profile/work",
    confirm: (question) => {
      questions.push(question);
      return true;
    },
  });
  await app.start();
  assert.ok(buttonNamed(main, "Sign in again"), "a signed-in profile is signed in again, not for the first time");
  buttonNamed(main, "Sign out").click();
  await settled();
  assert.deepEqual(questions, [signOutQuestion("work")]);
  assert.deepEqual(world.writes()[0].body, { step: "logout" });

  const folder = main.byTag("form").at(-1);
  folder.byTag("input")[0].value = " /Users/me/project ";
  folder.byTag("input")[0].dispatch("input");
  folder.dispatch("submit");
  await settled();
  const pin = world.writes().at(-1);
  assert.equal(pin.path, "pin");
  assert.deepEqual(pin.body, { name: "work", dir: "/Users/me/project" });
  assert.deepEqual(pin.headers, HEADERS);

  await app.followHash("#profile/zk");
  buttonNamed(main, "Sign out").click();
  await settled();
  assert.deepEqual(world.writes().at(-1).body, { step: "logout" });
  assert.match(read(main), /zk is signed out\./u);
});

test("an account that only serves models is found by name and asked for what its provider asks, its key and its plan", async () => {
  const world = daemon();
  const lake = { name: "lake", provider: "databricks", account: "Databricks API key", signedIn: true, dir: null };
  world.answers.profiles = [WORK, lake];
  world.answers["POST profiles"] = {
    profile: { name: "lake", provider: "databricks" },
    location: "file",
    warnings: [],
  };
  world.answers["profiles/lake/login"] = { name: "lake", signedIn: true, holds: "key", flow: null };
  const { app, main } = boot(world, { hash: "#add" });
  await app.start();
  const search = main.byTag("input").find((one) => one.getAttribute("type") === "search");
  search.value = "datab";
  search.dispatch("input");
  const found = main.byTag("article").at(-1);
  assert.match(read(found), /^Databricks, by an API key/u);
  buttonNamed(found, "Choose").click();
  const type = (at, value) => {
    const field = main.byTag("form")[0].byTag("input")[at];
    field.value = value;
    field.dispatch("input");
  };
  type(0, "lake");
  type(1, "dbc.cloud.example");
  type(2, " key-not-real ");
  type(4, "$3");
  assert.equal(main.byTag("form")[0].byTag("input")[2].getAttribute("type"), "password");
  main.byTag("form")[0].dispatch("submit");
  await settled();
  assert.deepEqual(world.writes()[0].body, {
    name: "lake",
    provider: "databricks",
    way: "key",
    asked: { host: "dbc.cloud.example" },
    limits: { plan: "metered", dailyBudgetUsd: 3 },
    apiKey: "key-not-real",
    email: "",
    check: true,
  });
  assert.equal(main.byClass("active")[0].textContent, "5. Done");
});

test("a subscription is signed in to by the daemon: the page shows the address, and the code where there is one", async () => {
  const world = daemon();
  const plan = { name: "plan", provider: "openai", account: "signed out", signedIn: false, dir: null };
  world.answers.profiles = [WORK, plan];
  world.answers["POST profiles"] = { profile: { name: "plan", provider: "openai" }, location: null, warnings: [] };
  world.answers["POST profiles/plan/login"] = { state: "waiting", startedAtMs: 9 };
  const login = { name: "plan", signedIn: false, holds: "subscription", provider: "OpenAI", flow: null };
  world.answers["profiles/plan/login"] = login;
  const { app, main } = boot(world, { hash: "#add" });
  await app.start();
  buttonNamed(
    main.byTag("article").find((one) => read(one).startsWith("ChatGPT")),
    "Choose",
  ).click();
  const way = main.byTag("form")[0].byTag("select")[0];
  way.value = "subscription";
  way.dispatch("change");
  const [name] = main.byTag("form")[0].byTag("input");
  assert.equal(main.byTag("form")[0].byTag("input").length, 1, "no key and no plan: the subscription says both");
  name.value = "plan";
  name.dispatch("input");
  main.byTag("form")[0].dispatch("submit");
  await settled();
  assert.equal(world.writes()[0].body.way, "subscription");
  assert.equal(world.writes()[0].body.limits, null);
  assert.equal(main.byClass("active")[0].textContent, "3. Sign in");
  main.byTag("form")[0].dispatch("submit");
  await settled();
  assert.deepEqual(world.writes().at(-1).body, { step: "start" });
  const flow = { state: "waiting", url: "https://auth.example/device", userCode: "ABCD-1234", startedAtMs: 9 };
  world.answers["profiles/plan/login"] = { ...login, flow };
  await app.store.handle({ kind: "profiles", login: "waiting" });
  assert.match(read(main), /ABCD-1234 Open the page on any device/u);
  assert.equal(main.byTag("form").length, 0, "nothing is pasted back");
  assert.ok(buttonNamed(main, "Cancel the sign-in"));
});

test("a plan that begins with a notice is signed in to only by the button under it, which says so to the daemon", async () => {
  const world = daemon();
  world.answers.profiles = [
    WORK,
    { name: "ultra", provider: "google-ai-plan", account: "signed out", signedIn: false, dir: null },
  ];
  world.answers["profiles/ultra"] = { name: "ultra", provider: "google-ai-plan", signedIn: false };
  world.answers["profiles/ultra/login"] = {
    name: "ultra",
    signedIn: false,
    holds: "subscription",
    provider: "Google AI Ultra",
    flow: null,
    notice: "People may read it.",
  };
  world.answers["POST profiles/ultra/login"] = { state: "waiting", startedAtMs: 9 };
  const { app, main } = boot(world, { hash: "#profile/ultra" });
  await app.start();
  await settled();
  assert.match(read(main), /People may read it\./u);
  const agree = main.byTag("button").find((one) => one.textContent.startsWith("I agree"));
  assert.ok(agree, "the button says what it does");
  main
    .byTag("form")
    .find((one) => one.byTag("button").includes(agree))
    .dispatch("submit");
  await settled();
  assert.deepEqual(world.writes().at(-1).body, { step: "start", agreed: true });
});

test("what an account's sessions run on is chosen on its page, and not asked where only one thing can", async () => {
  const world = daemon();
  world.answers["profiles/work"] = { ...WORK, runs: { on: "claude-code", can: ["claude-code", "native"] } };
  world.answers["PUT profiles/work/harness"] = { name: "work", harness: "native" };
  const { app, main } = boot(world, { hash: "#profile/work" });
  await app.start();
  await settled();
  const choice = main.byTag("select").find((one) => read(one).includes("native"));
  assert.equal(choice.value, "claude-code");
  choice.value = "native";
  choice.dispatch("change");
  await settled();
  const sent = world.writes()[0];
  assert.equal(sent.path, "profiles/work/harness");
  assert.deepEqual(sent.body, { harness: "native" });

  const alone = daemon();
  alone.answers["profiles/work"] = { ...WORK, runs: { on: "native", can: ["native"] } };
  const page = boot(alone, { hash: "#profile/work" });
  await page.app.start();
  await settled();
  assert.doesNotMatch(read(page.main), /Runs on/u);
});
