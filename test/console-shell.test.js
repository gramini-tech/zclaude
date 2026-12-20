import assert from "node:assert/strict";
import test from "node:test";

import { createApi } from "../rust/assets/app/api.js";
import { hashFor, NAV, parseHash, createApp } from "../rust/assets/app/shell.js";
import { buttonNamed, fakeDocument, read } from "./console-dom.js";

Object.defineProperty(globalThis, "document", { value: fakeDocument(), configurable: true });

const NOW = new Date(2026, 11, 20, 10, 0).getTime();
const alphabetical = (a, b) => a.localeCompare(b);
const settled = () =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

const RANKING = { at: NOW, nextEvent: null, classes: { opus: [] }, accounts: [], sittingOut: [] };
const WORK = { name: "work", provider: "anthropic", account: "me@example.com", signedIn: true, dir: "/p/work" };

/** The daemon as the page's fetch sees it: every call recorded, each answered from a table. */
function daemon() {
  const world = {
    calls: [],
    refuse: {},
    ended: false,
    answers: {
      overview: {
        version: "0.1.0",
        off: false,
        permissionMode: "claude",
        accounts: [],
        profiles: [],
        router: { enabled: false, mode: "sticky" },
      },
      state: {
        classes: ["opus"],
        targets: { session: { kind: "session" }, alternates: { kind: "alternates" } },
        routes: { opus: { to: ["session"] } },
        ranking: RANKING,
        summary: { requests: 2, tokens: 12 },
      },
      "log?n=100": { entries: [] },
      "router/models": {
        zai: {
          provider: "zai",
          models: [
            { id: "glm-5", fast: false, contextWindow: 200_000, contextFrom: "published" },
            { id: "glm-5-air", fast: true, contextWindow: 128_000, contextFrom: "override" },
          ],
          source: "cached",
          detail: "an hour old",
        },
      },
      profiles: [WORK],
      "profiles/work": { ...WORK, binding: { state: "unbound" } },
      use: { active: "claude", since: null, pins: {} },
      sessions: { sessions: [], byProfile: {} },
      router: {
        enabled: false,
        anthropic: "sticky",
        risk: { sticky: ["a risk"], balanced: ["another"] },
        running: null,
        routes: {},
        alternates: [],
      },
      mode: { mode: "claude", text: "", modes: ["claude", "auto"], next: "auto" },
    },
  };
  world.fetchFn = async (url, init = {}) => {
    const path = url.split("/__zclaude/api/", 2)[1];
    const body = init.body ? JSON.parse(init.body) : undefined;
    world.calls.push({ method: init.method, path, headers: init.headers, body });
    if (world.ended) return { ok: false, status: 401, text: async () => '{"error":"open this page"}' };
    const named = `${init.method} ${path}`;
    if (Object.hasOwn(world.refuse, named)) {
      const [status, reply] = world.refuse[named];
      return { ok: false, status, text: async () => JSON.stringify(reply) };
    }
    const reply = world.answers[named] ?? world.answers[path] ?? { ok: true, echo: body };
    return { ok: true, status: 200, text: async () => JSON.stringify(reply) };
  };
  world.reads = () => world.calls.filter((call) => call.method === "GET").map((call) => `/${call.path}`);
  world.writes = () => world.calls.filter((call) => call.method !== "GET");
  return world;
}

/** An app over a fake daemon, drawn into a fake page, its hash kept on a fake location. */
function boot(world, { confirm = () => true, hash = "" } = {}) {
  const location = { hash };
  const questions = [];
  const app = createApp({
    api: createApi({ fetchFn: world.fetchFn, csrf: "csrf-value" }),
    confirm: (question) => {
      questions.push(question);
      return confirm(question);
    },
    now: () => NOW,
    location,
  });
  const main = fakeDocument().createElement("main");
  const nav = fakeDocument().createElement("nav");
  app.mount({ main, nav });
  return { app, main, nav, location, questions };
}

test("the hash names a page, and a page names its hash", () => {
  assert.deepEqual(
    NAV.map(([id]) => id),
    ["overview", "profiles", "sessions", "router"],
  );
  assert.deepEqual(parseHash(""), { page: "overview", name: "" });
  assert.deepEqual(parseHash("#router"), { page: "router", name: "" });
  assert.deepEqual(parseHash("#/sessions"), { page: "sessions", name: "" });
  assert.deepEqual(parseHash("#profile/acme%20west"), { page: "profile", name: "acme west" });
  assert.deepEqual(parseHash("#profile"), { page: "overview", name: "" });
  assert.deepEqual(parseHash("#nope"), { page: "overview", name: "" });
  assert.equal(hashFor("router"), "#router");
  assert.equal(hashFor("profile", "acme west"), "#profile/acme%20west");
});

test("each page reads only what it shows, and a change on the feed re-reads exactly that", async () => {
  const world = daemon();
  const { app, main, nav, location } = boot(world);
  await app.start();
  assert.equal(location.hash, "#overview");
  assert.match(read(main), /^Overview zclaude on/u);
  assert.deepEqual(world.reads().toSorted(alphabetical), ["/overview", "/state"]);
  assert.deepEqual(
    nav.byTag("a").map((a) => `${a.textContent}${a.className === "active" ? "*" : ""}`),
    ["Overview*", "Profiles", "Sessions", "Router"],
  );

  await app.followHash("#router");
  await settled();
  assert.deepEqual(world.reads().slice(2).toSorted(alphabetical), [
    "/log?n=100",
    "/mode",
    "/overview",
    "/router",
    "/router/models",
    "/state",
  ]);
  assert.match(read(main), /^Router routing off/u);
  assert.equal(nav.byClass("active")[0].textContent, "Router");

  const before = world.calls.length;
  await app.store.handle({ kind: "files" });
  await settled();
  assert.equal(world.calls.length, before + 5, "an event of a kind the page does not know re-reads the open page");

  await app.followHash("#sessions");
  assert.match(read(main), /^Sessions 0 running/u);
  assert.equal(location.hash, "#sessions", "the hash was already there, so it is not written again");
});

test("a profile is opened by the hash, and its removal asks first, sends the write and returns to the list", async () => {
  const world = daemon();
  const { app, main, questions, location } = boot(world, { hash: "#profiles" });
  await app.start();
  buttonNamed(main, "work").click();
  await settled();
  assert.equal(location.hash, "#profile/work");
  assert.match(read(main), /^work All profiles/u);
  assert.ok(world.reads().includes("/profiles/work"));
  assert.ok(!world.reads().includes("/router"), "a profile's page reads nothing of the router");

  buttonNamed(main, "Remove").click();
  await settled();
  assert.deepEqual(questions, ['Remove profile "work"? Its login, its folder and its registry entry go with it.']);
  const [remove] = world.writes();
  assert.equal(remove.method, "DELETE");
  assert.equal(remove.path, "profiles/work");
  assert.deepEqual(remove.headers, { "content-type": "application/json", "x-zclaude-csrf": "csrf-value" });
  assert.equal(location.hash, "#profiles");
  assert.match(read(main), /Removed work\./u);
});

test("a no at the question sends nothing; a write the daemon refused is reported with its reason", async () => {
  const world = daemon();
  const refused = boot(world, { confirm: () => false, hash: "#profile/work" });
  await refused.app.start();
  buttonNamed(refused.main, "Remove").click();
  await settled();
  assert.equal(world.writes().length, 0);
  assert.equal(refused.location.hash, "#profile/work");

  world.refuse["DELETE profiles/work"] = [
    409,
    { error: '"work" has 1 session running (pid 7).', hint: "Quit it first." },
  ];
  const asked = boot(world, { hash: "#profile/work" });
  await asked.app.start();
  buttonNamed(asked.main, "Remove").click();
  await settled();
  assert.equal(world.writes().at(-1).method, "DELETE");
  assert.match(read(asked.main), /"work" has 1 session running \(pid 7\)\. Quit it first\./u);
  assert.equal(asked.location.hash, "#profile/work", "a refused removal stays on the profile");
});

test("a rename goes through the write and follows the profile to its new name", async () => {
  const world = daemon();
  world.answers["profiles/acme"] = { ...WORK, name: "acme" };
  world.answers["PATCH profiles/work"] = { renamed: true, from: "work", to: "acme" };
  const { app, main, location } = boot(world, { hash: "#profile/work" });
  await app.start();
  buttonNamed(main, "Rename").click();
  const form = main.byTag("form")[0];
  form.byTag("input")[0].value = "acme";
  form.byTag("input")[0].dispatch("input");
  form.dispatch("submit");
  await settled();
  const patch = world.writes()[0];
  assert.equal(patch.method, "PATCH");
  assert.deepEqual(patch.body, { to: "acme" });
  assert.equal(location.hash, "#profile/acme");
  assert.match(read(main), /^Renamed to acme\. acme All profiles/u);
});

test("routing is turned on only after the risk was accepted and the question answered", async () => {
  const world = daemon();
  const no = boot(world, { confirm: () => false, hash: "#router" });
  await no.app.start();
  const accept = no.main.byTag("input")[0];
  accept.checked = true;
  accept.dispatch("change");
  buttonNamed(no.main, "Turn routing on").click();
  await settled();
  assert.equal(world.writes().length, 0, "a no at the question leaves routing off");
  assert.equal(buttonNamed(no.main, "Turn routing on").disabled, true, "and the acceptance is asked again");

  const yes = boot(world, { hash: "#router" });
  await yes.app.start();
  const box = yes.main.byTag("input")[0];
  box.checked = true;
  box.dispatch("change");
  buttonNamed(yes.main, "Turn routing on").click();
  await settled();
  const on = world.writes()[0];
  assert.equal(on.path, "router/on");
  assert.deepEqual(on.body, { balanced: false });
  assert.match(read(yes.main), /Routing is on, sticky\./u);
});

test("an ended session is said and nothing more is read", async () => {
  const world = daemon();
  const { app, main } = boot(world);
  await app.start();
  world.ended = true;
  await app.store.handle({ kind: "files" });
  assert.match(read(main), /This page's session has ended: open it again with `zclaude open`\./u);
  const reads = world.reads().length;
  await app.followHash("#router");
  assert.equal(world.reads().length, reads);
  assert.match(read(main), /This page's session has ended/u);
});

test("a changed chain is saved as one PUT per class; one the daemon refused stays in the draft with its reason", async () => {
  const world = daemon();
  const { app, main } = boot(world, { hash: "#router" });
  await app.start();
  await settled();
  const sonnet = main.byClass("chain")[2];
  assert.equal(buttonNamed(main, "Save routes").disabled, true, "nothing to save yet");

  sonnet.byTag("select")[0].value = "alternates";
  sonnet.byTag("select")[0].dispatch("change");
  await settled();
  const save = buttonNamed(main, "Save routes");
  assert.equal(save.disabled, false);
  assert.deepEqual(
    main
      .byClass("chain")[2]
      .byTag("select")
      .map((pick) => pick.value),
    ["alternates", ""],
    "a blank in the middle of the saved chain is gone once the first slot changes",
  );
  save.click();
  await settled();
  const puts = world.writes().filter((call) => call.path === "router/routes");
  assert.deepEqual(
    puts.map((call) => call.body),
    [{ class: "sonnet", to: ["alternates"] }],
  );
  assert.equal(puts[0].method, "PUT");
  assert.deepEqual(puts[0].headers, { "content-type": "application/json", "x-zclaude-csrf": "csrf-value" });
  assert.equal(buttonNamed(main, "Save routes").disabled, true, "a saved chain is no longer a draft");
  assert.match(read(main), /Routes saved\./u);

  world.refuse["PUT router/routes"] = [
    400,
    { error: 'The route table was not changed: sonnet: "nope" no longer exists', hint: "Name targets the table has." },
  ];
  main.byClass("chain")[1].byTag("select")[0].value = "nope";
  main.byClass("chain")[1].byTag("select")[0].dispatch("change");
  await settled();
  buttonNamed(main, "Save routes").click();
  await settled();
  assert.equal(buttonNamed(main, "Save routes").disabled, false, "a refused chain is still a draft");
  assert.match(
    read(main),
    /The route table was not changed: sonnet: "nope" no longer exists Name targets the table has\./u,
  );
});

test("the model list is read apart from the page, and refreshed on request", async () => {
  const world = daemon();
  const { app, main } = boot(world, { hash: "#router" });
  await app.start();
  assert.match(read(main), /Reading the model list/u, "the page is drawn before the providers answer");
  await settled();
  const text = read(main);
  assert.match(text, /session session whatever was requested alternates alternates whatever was requested/u);
  assert.match(text, /Models zai .* glm-5 200K, published by Z\.ai Set .* zai: cached \(an hour old\)/u);
  assert.match(text, /Accounts No Claude account yet\. Nobody is sitting out\./u);
  assert.match(text, /Recent requests 2 requests, 12 tokens\./u);
  const before = world.reads().filter((path) => path === "/router/models").length;
  buttonNamed(main, "Refresh the model list").click();
  await settled();
  assert.equal(world.reads().filter((path) => path === "/router/models").length, before + 1);
  assert.equal(buttonNamed(main, "Refresh the model list").disabled, false);
});

test("a model's context window is set by hand, refused with the daemon's words, and cleared", async () => {
  const world = daemon();
  world.refuse["PUT router/models/context"] = [
    400,
    { error: "contextWindow is a token count, from 1000 to 100000000, or null" },
  ];
  const { app, main } = boot(world, { hash: "#router" });
  await app.start();
  await settled();
  const row = main.byTag("tr").find((tr) => read(tr).startsWith("glm-5 "));
  assert.match(read(row), /^glm-5 200K, published by Z\.ai/u);
  const field = row.byTag("input")[0];
  assert.equal(buttonNamed(row, "Clear"), null, "nothing to clear while it is the published value");

  field.value = "1M";
  field.dispatch("input");
  buttonNamed(row, "Set").click();
  await settled();
  const put = world.writes().find((call) => call.path === "router/models/context");
  assert.equal(put.method, "PUT");
  assert.deepEqual(put.body, { id: "glm-5", contextWindow: 1_000_000 });
  assert.deepEqual(put.headers, { "content-type": "application/json", "x-zclaude-csrf": "csrf-value" });
  const refused = main.byTag("tr").find((tr) => read(tr).startsWith("glm-5 "));
  assert.equal(
    refused.byClass("refused")[0].textContent,
    "contextWindow is a token count, from 1000 to 100000000, or null",
  );
  assert.equal(refused.byTag("input")[0].value, "1M", "what was typed stays for a correction");

  main
    .byTag("tr")
    .find((tr) => read(tr).startsWith("glm-5 "))
    .byTag("input")[0].value = "soon";
  buttonNamed(
    main.byTag("tr").find((tr) => read(tr).startsWith("glm-5 ")),
    "Set",
  ).click();
  await settled();
  assert.equal(
    world.writes().filter((call) => call.path === "router/models/context").length,
    1,
    "what is not a count is not sent",
  );
  assert.match(read(main.byClass("refused")[0]), /Write a token count, like 1M, 200K or 128000\./u);

  delete world.refuse["PUT router/models/context"];
  const air = main.byTag("tr").find((tr) => read(tr).startsWith("glm-5-air"));
  buttonNamed(air, "Clear").click();
  await settled();
  const clear = world.writes().findLast((call) => call.path === "router/models/context");
  assert.deepEqual(clear.body, { id: "glm-5-air", contextWindow: null });
  assert.equal(main.byClass("refused").length, 0, "a taken write clears the refusal");
  assert.equal(
    world.reads().filter((path) => path === "/router/models").length,
    2,
    "the list is read again after a taken write",
  );
});
