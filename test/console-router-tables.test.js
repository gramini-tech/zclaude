import assert from "node:assert/strict";
import test from "node:test";

import {
  accountState,
  accountsTable,
  chainEditor,
  cleanChain,
  contextText,
  modelSource,
  modelsTables,
  requestRow,
  requestsTable,
  resolvesTo,
  routesBlock,
  sittingOutText,
  targetsTable,
  totalsLine,
} from "../rust/assets/app/pages/router-tables.js";
import { parseTokens, tokensText } from "../rust/assets/app/format.js";
import { buttonNamed, fakeDocument, read } from "./console-dom.js";

Object.defineProperty(globalThis, "document", { value: fakeDocument(), configurable: true });

const NOW = new Date(2026, 11, 20, 10, 0).getTime();
const MINUTE = 60_000;
const ZAI = {
  provider: "zai",
  models: [
    {
      id: "glm-5",
      label: "GLM 5",
      contextWindow: 200_000,
      maxOutput: 32_768,
      releasedAt: "2026-11-01",
      fast: false,
      contextFrom: "published",
    },
    {
      id: "glm-5-air",
      label: "GLM 5 Air",
      contextWindow: 128_000,
      maxOutput: 8192,
      releasedAt: null,
      fast: true,
      contextFrom: "override",
    },
  ],
  source: "cached",
  fetchedAt: 1,
  detail: "read an hour ago",
};
const TARGETS = {
  session: { kind: "session" },
  alternates: { kind: "alternates" },
  glm: { kind: "zai", zaiProfile: null, model: "latest" },
  "glm-fast": { kind: "zai", zaiProfile: "zai", model: "latest:fast" },
  "glm-old": { kind: "zai", zaiProfile: null, model: "glm-4.6" },
  opus: { kind: "anthropic", profile: "auto", model: "opus-4-8" },
  any: { kind: "anthropic", profile: "work" },
};

test("a chain is its targets without a blank or a repeat", () => {
  assert.deepEqual(cleanChain(["a", "", "b", "a"]), ["a", "b"]);
  assert.deepEqual(cleanChain([""]), []);
});

test("a chain's slots: choosing one rewrites the chain and tells the page", () => {
  const changes = [];
  const editor = chainEditor(["session"], ["session", "alternates"], (next) => {
    changes.push(next);
  });
  const picks = editor.byTag("select");
  assert.deepEqual(
    picks.map((pick) => pick.value),
    ["session", ""],
    "the chain and one spare slot",
  );
  assert.deepEqual(
    picks[0].byTag("option").map((option) => option.textContent),
    ["-- nowhere --", "session", "alternates"],
  );
  assert.deepEqual(
    picks[1].byTag("option").map((option) => option.textContent),
    ["-- add --", "session", "alternates"],
  );
  assert.equal(editor.byClass("pin").length, 1, "a chain of one is pinned");

  picks[1].value = "alternates";
  picks[1].dispatch("change");
  assert.deepEqual(changes, [["session", "alternates"]]);
  // The page redraws the editor with the new chain; the next change is made there.
  const redrawn = chainEditor(changes.at(-1), ["session", "alternates"], (next) => {
    changes.push(next);
  });
  redrawn.byTag("select")[0].value = "";
  redrawn.byTag("select")[0].dispatch("change");
  assert.deepEqual(changes.at(-1), ["alternates"], "a blank in the first slot leaves the rest");

  const two = chainEditor(["session", "alternates"], ["session", "alternates"], () => {});
  assert.equal(two.byClass("pin").length, 0);
  two.byTag("select")[0].value = "alternates";
  two.byTag("select")[0].dispatch("change");
  const again = chainEditor(["alternates", "alternates"], ["alternates"], (next) => assert.fail(String(next)));
  assert.equal(again.byTag("select").length, 3);
});

test("a Z.ai selector resolves against the live list; anything else says what it asks for", () => {
  assert.equal(resolvesTo(TARGETS.session, { zai: ZAI }), "whatever was requested");
  assert.equal(resolvesTo(TARGETS.any, { zai: ZAI }), "whatever was requested");
  assert.equal(resolvesTo(TARGETS.opus, { zai: ZAI }), "opus-4-8 (as asked)");
  assert.equal(resolvesTo(TARGETS.glm, null), "reading the model list...");
  assert.equal(resolvesTo(TARGETS.glm, { zai: ZAI }), "glm-5");
  assert.equal(resolvesTo(TARGETS["glm-fast"], { zai: ZAI }), "glm-5-air");
  assert.equal(resolvesTo(TARGETS["glm-old"], { zai: ZAI }), 'glm-5, and "glm-4.6" is no longer listed');
  assert.equal(resolvesTo({ kind: "zai", model: "glm-5-air" }, { zai: ZAI }), "glm-5-air");
  assert.equal(resolvesTo(TARGETS.glm, { zai: { models: [] } }), "nothing published");
});

test("targets, models and accounts as tables", () => {
  const rows = targetsTable(TARGETS, { zai: ZAI })
    .byTag("tbody")[0]
    .byTag("tr")
    .map((row) => read(row));
  assert.deepEqual(rows.slice(0, 4), [
    "session session whatever was requested",
    "alternates alternates whatever was requested",
    "glm zai Z.ai, latest glm-5",
    "glm-fast zai zai, latest:fast glm-5-air",
  ]);
  assert.equal(rows[4], 'glm-old zai Z.ai, glm-4.6 glm-5, and "glm-4.6" is no longer listed');
  assert.equal(rows[5], "opus anthropic auto, opus-4-8 opus-4-8 (as asked)");
  assert.match(read(targetsTable({}, null)), /The table has no target\./u);

  assert.match(read(modelsTables(null)), /Reading the model list/u);
  assert.equal(
    read(modelsTables({ unavailable: "api.z.ai is not answering" })),
    "The model list could not be read: api.z.ai is not answering",
  );
  assert.match(read(modelsTables({})), /No provider lists a model\./u);
  const models = read(modelsTables({ zai: ZAI, anthropic: { ...ZAI, provider: "anthropic", models: [] } }));
  assert.match(
    models,
    /^zai Model Label Context window Max output Released Fast glm-5 GLM 5 200K, published by Z\.ai Set 32,768 2026-11-01 glm-5-air GLM 5 Air 128K, set by hand Set Clear 8,192 yes anthropic/u,
  );
  assert.equal(modelSource(null), "");
  assert.equal(modelSource({ unavailable: "x" }), "");
  assert.equal(modelSource({ zai: ZAI }), "zai: cached (read an hour ago)");

  const ranking = {
    accounts: [
      {
        name: "work",
        plan: "Pro",
        windows: [
          { name: "fiveHour", pct: 12.4 },
          { name: "weekly", pct: 70 },
        ],
      },
      { name: "side", plan: "Max 5x", signedOut: true },
      { name: "old", refreshExpired: true },
      { name: "bad", quarantined: true, signedOut: true },
    ],
    sittingOut: [
      { name: "side", klass: "opus", until: NOW + 5 * MINUTE, why: "rate limited" },
      { name: "bad", klass: null, until: NOW + 60 * MINUTE, why: "full" },
    ],
  };
  assert.deepEqual(
    accountsTable(ranking)
      .byTag("tbody")[0]
      .byTag("tr")
      .map((row) => read(row)),
    ["work Pro ok 12% 70%", "side Max 5x signed out", "old login expired", "bad quarantined"],
  );
  assert.equal(
    sittingOutText(ranking.sittingOut, NOW),
    "Sitting out: side for opus until 10:05 (in 5m), rate limited; bad until 11:00 (in 1h 0m), full.",
  );
  assert.equal(sittingOutText([], NOW), "Nobody is sitting out.");
});

test("recent requests: who answered, how it went, and the totals", () => {
  const entries = [
    {
      at: NOW,
      klass: "opus",
      target: "any",
      via: "work",
      model: "opus-4-8",
      status: 200,
      ms: 812,
      usage: { input: 1200, output: 300 },
    },
    { at: NOW, klass: "haiku", target: "glm", via: "glm", status: 429, ms: 5, usage: null },
    { at: NOW, klass: "sonnet", status: 500, ms: 9 },
  ];
  const statuses = requestRow(entries[0])[4];
  assert.equal(statuses.className, "status ok");
  assert.equal(requestRow(entries[1])[4].className, "status wait");
  assert.equal(requestRow(entries[2])[4].className, "status bad");
  const rows = requestsTable({ entries })
    .byTag("tbody")[0]
    .byTag("tr")
    .map((row) => read(row));
  assert.equal(rows[0], "10:00:00 opus any then work opus-4-8 200 812 1200 in, 300 out");
  assert.equal(rows[1], "10:00:00 haiku glm 429 5");
  assert.equal(rows[2], "10:00:00 sonnet 500 9");
  assert.match(read(requestsTable(null)), /No request has gone through the router yet\./u);
  assert.equal(totalsLine(null), "");
  assert.equal(totalsLine({ summary: { requests: 1234, tokens: 56_789 } }), "1,234 requests, 56,789 tokens.");
});

test("the routes block saves only a changed chain and shows a refusal beside the chains", () => {
  const state = { targets: TARGETS, routes: { opus: { to: ["session"] } } };
  const changed = [];
  const idle = routesBlock(
    state,
    { draft: {}, error: null },
    {
      change: (draft) => {
        changed.push(draft);
      },
      save: () => {},
    },
  );
  assert.equal(buttonNamed(idle, "Save routes").disabled, true);
  assert.equal(idle.byClass("chain").length, 4);

  const sonnet = idle.byClass("chain")[2];
  sonnet.byTag("select")[0].value = "glm";
  sonnet.byTag("select")[0].dispatch("change");
  assert.deepEqual(changed, [{ sonnet: ["glm"] }]);

  const dirty = routesBlock(state, { draft: { sonnet: ["glm"] }, error: "not changed" }, { change() {}, save() {} });
  assert.equal(buttonNamed(dirty, "Save routes").disabled, false);
  assert.deepEqual(
    dirty
      .byClass("chain")[2]
      .byTag("select")
      .map((pick) => pick.value),
    ["glm", ""],
    "the draft, not what was saved, is in the slots",
  );
  assert.equal(dirty.byClass("error")[0].textContent, "not changed");
});

test("a token count as typed, and as written back", () => {
  assert.equal(parseTokens("1M"), 1_000_000);
  assert.equal(parseTokens("200k"), 200_000);
  assert.equal(parseTokens(" 1.5m "), 1_500_000);
  assert.equal(parseTokens("128000"), 128_000);
  assert.equal(parseTokens("1,000,000"), 1_000_000);
  assert.equal(parseTokens("500 K"), 500_000);
  for (const bad of ["", "soon", "M", "-5K", "0", "1.234567K", null, undefined]) {
    assert.equal(parseTokens(bad), null, String(bad));
  }
  assert.equal(tokensText(1_000_000), "1M");
  assert.equal(tokensText(1_500_000), "1.5M");
  assert.equal(tokensText(200_000), "200K");
  assert.equal(tokensText(131_072), "131.1K");
  assert.equal(tokensText(999), "999");
  assert.equal(tokensText(null), "unknown");
  assert.equal(contextText({ contextWindow: 1_000_000, contextFrom: "provider" }), "1M, from the provider");
  assert.equal(contextText({ contextWindow: 500_000, contextFrom: "override" }), "500K, set by hand");
  assert.equal(contextText({ contextWindow: null, contextFrom: null }), "unknown");
  assert.equal(contextText({ contextWindow: 2000, contextFrom: null }), "2K, source not recorded");
});

test("the context editor: typed text is kept, Set and Clear reach the handlers with the model's id", () => {
  const sent = [];
  const view = { drafts: {}, error: null };
  const handlers = {
    set: (id, typed) => {
      sent.push(["set", id, typed]);
    },
    clear: (id) => {
      sent.push(["clear", id]);
    },
  };
  const models = { zai: ZAI };
  const draw = () => modelsTables(models, view, handlers);
  const row = (root) => root.byTag("tr").find((tr) => read(tr).startsWith("glm-5 "));
  const field = row(draw()).byTag("input")[0];
  field.value = " 1M ";
  field.dispatch("input");
  buttonNamed(row(draw()), "Set").click();
  assert.deepEqual(sent, [["set", "glm-5", " 1M "]]);
  assert.equal(row(draw()).byTag("input")[0].value, " 1M ", "what was typed survives a redraw");

  const air = (root) => root.byTag("tr").find((tr) => read(tr).startsWith("glm-5-air"));
  buttonNamed(air(draw()), "Clear").click();
  assert.deepEqual(sent.at(-1), ["clear", "glm-5-air"], "Clear is offered for a window set by hand");

  view.error = { id: "glm-5", text: "refused by the daemon" };
  assert.equal(row(draw()).byClass("refused")[0].textContent, "refused by the daemon");
  assert.equal(row(draw()).byTag("input")[0].getAttribute("aria-label"), "Context window of glm-5");
  assert.equal(modelsTables({ unavailable: "down" }, view, handlers).className, "notice error");
});

test("the state column says when an account is locked, sitting out or waits for a sign-in", () => {
  assert.equal(accountState({ locked: { source: "manual", until: null, why: "desktop" } }), "locked");
  assert.equal(accountState({ locked: { source: "penalty", until: 1, why: "429" } }), "sitting out");
  assert.equal(
    accountState({ signedOut: true, locked: { source: "auth", why: "sign in on this machine" } }),
    "signed out",
  );
  assert.equal(accountState({ locked: { source: "auth", why: "the access token has expired" } }), "needs sign-in");
  assert.equal(
    accountState({ locked: { source: "manual" }, quarantined: true }),
    "locked",
    "a hand lock names the row",
  );
  assert.equal(accountState({ locked: null }), "ok");
});
