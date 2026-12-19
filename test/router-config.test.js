/* eslint-disable unicorn/prefer-https -- the fake LAN endpoints are plain http, as vLLM is */
// Version 2 of the route table: its target kinds, the Anthropic mode, what an
// older table keeps and loses, and how a table from 0.4.0 that still holds an
// endpoint is told to move it to a profile.

import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { describe, it } from "node:test";

import {
  ANTHROPIC_MODES,
  CONFIG_VERSION,
  DEFAULT_ROUTER_CONFIG,
  loadRouterConfig,
  TARGET_KINDS,
  writeRouterConfig,
} from "../src/router/config.js";
import { candidatesFor, validateRouteTable } from "../src/router/table.js";
import { getRegistered, registryPath } from "../src/profiles/registry.js";
import { tempHome } from "./helpers.js";

async function load(raw) {
  const home = await tempHome();
  const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude") };
  try {
    await writeRouterConfig(raw, { env });
    return await loadRouterConfig({ env });
  } finally {
    await home.cleanup();
  }
}

describe("the defaults", () => {
  it("send the main agent to the session and sonnet and haiku to alternates, then the session", () => {
    assert.equal(CONFIG_VERSION, 2);
    const { routes, anthropic } = DEFAULT_ROUTER_CONFIG;
    assert.equal(anthropic, "sticky");
    for (const klass of ["fable", "opus", "unknown"]) assert.deepEqual(routes[klass].to, ["session"]);
    for (const klass of ["sonnet", "haiku"]) assert.deepEqual(routes[klass].to, ["alternates", "session"]);
    assert.deepEqual(ANTHROPIC_MODES, ["sticky", "balanced"]);
    // A server of your own is a profile (`account add --provider vllm`), read
    // by the selector from the registry: the table has no kind for it.
    assert.deepEqual([...TARGET_KINDS], ["session", "anthropic", "zai", "alternates"]);
    assert.deepEqual(Object.keys(DEFAULT_ROUTER_CONFIG.targets), ["session", "alternates", "any"]);
    assert.ok(!JSON.stringify(DEFAULT_ROUTER_CONFIG._readme).includes("router endpoint"));
  });

  it("are a valid table whose every route resolves", () => {
    assert.equal(validateRouteTable(DEFAULT_ROUTER_CONFIG).ok, true);
    for (const klass of ["opus", "sonnet", "haiku"])
      assert.equal(candidatesFor(DEFAULT_ROUTER_CONFIG, klass).detail, null);
  });
});

describe("reading target kinds", () => {
  it("keeps session and alternates as bare kinds", async () => {
    const { config } = await load({
      version: 2,
      targets: { me: { kind: "session", profile: "work" }, all: { kind: "alternates", model: "x" } },
    });
    assert.deepEqual(config.targets.me, { kind: "session" });
    assert.deepEqual(config.targets.all, { kind: "alternates" });
  });
});

describe("an endpoint target, which is a profile now", () => {
  for (const [why, entry, url] of [
    [
      "with a url",
      { kind: "endpoint", url: "http://ml.lan:8000", model: "qwen3", contextWindow: 32_768, tools: true },
      "http://ml.lan:8000",
    ],
    ["with no url", { kind: "endpoint", model: "m" }, "<url>"],
    ["with nothing but its kind", { kind: "endpoint" }, "<url>"],
  ]) {
    it(`is dropped ${why}, and the warning says what replaces it`, async () => {
      const { config, warnings, ok } = await load({
        version: 2,
        targets: { vllm: entry, glm: { kind: "zai", model: "latest" } },
        routes: { haiku: { to: ["vllm", "glm", "session"] } },
      });
      assert.equal(config.targets.vllm, undefined, "nothing of it is kept");
      assert.ok(config.targets.glm && config.targets.session && config.targets.alternates, "the rest stand");
      assert.equal(ok, false);
      assert.equal(warnings.length, 2, warnings.join(" | "));
      assert.equal(
        warnings[0],
        `target "vllm" is an endpoint; servers are profiles now: \`zclaude account add vllm --provider vllm --url ${url}\`, then remove it from this file.`,
      );
      assert.deepEqual(
        config.routes.haiku.to,
        ["glm", "session"],
        "a route naming it loses that name and keeps the rest",
      );
      assert.match(warnings[1], /route "haiku" names target "vllm", which does not exist/u);
    });
  }

  it("names the target as it was written, with whatever it had for a url", async () => {
    for (const [name, url, shown] of [
      ["ml.gramini", "http://ml.gramini.lan:8000", "http://ml.gramini.lan:8000"],
      ["with-dash_and.dots", 8000, "8000"],
      ["spaced name", null, "<url>"],
    ]) {
      const { warnings } = await load({ version: 2, targets: { [name]: { kind: "endpoint", url } } });
      assert.equal(
        warnings[0],
        `target "${name}" is an endpoint; servers are profiles now: \`zclaude account add ${name} --provider vllm --url ${shown}\`, then remove it from this file.`,
      );
    }
  });

  it("does not touch an alternates target, which is where those servers are reached through", async () => {
    const { config, warnings, ok } = await load({ version: 2, targets: { all: { kind: "alternates" } } });
    assert.deepEqual(config.targets.all, { kind: "alternates" });
    assert.equal(ok, true);
    assert.deepEqual(warnings, []);
  });
});

describe("the Anthropic mode", () => {
  it("reads sticky and balanced, falls back to sticky, and draws no warning", async () => {
    const balanced = await load({ version: 2, anthropic: "balanced" });
    assert.equal(balanced.config.anthropic, "balanced");
    assert.deepEqual(balanced.warnings, []);
    assert.equal((await load({ version: 2, anthropic: "rotate" })).config.anthropic, "sticky");
    assert.equal((await load({ version: 2 })).config.anthropic, "sticky");
  });
});

describe("an older table", () => {
  it("keeps its targets but takes the default routes, and says why once", async () => {
    const { config, warnings } = await load({
      version: 1,
      targets: { glm: { kind: "zai", model: "latest" }, work: { kind: "anthropic", profile: "work" } },
      routes: { opus: { to: ["work"] }, sonnet: { to: ["glm"] } },
    });
    assert.ok(config.targets.glm && config.targets.work);
    assert.deepEqual(config.routes.opus.to, ["session"]);
    assert.deepEqual(config.routes.sonnet.to, ["alternates", "session"]);
    assert.equal(warnings.filter((warning) => warning.includes("older zclaude")).length, 1);
  });

  it("says nothing about routes when the old table had none, and treats no version as old", async () => {
    const { warnings } = await load({ version: 1 });
    assert.ok(warnings.every((warning) => !warning.includes("older zclaude")));
    assert.deepEqual((await load({ routes: { opus: { to: ["any"] } } })).config.routes.opus.to, ["session"]);
  });

  it("reads a version-2 table's own routes, keeping the default for an unlisted class", async () => {
    const { config } = await load({
      version: 2,
      targets: { glm: { kind: "zai", model: "latest" } },
      routes: { haiku: { to: ["glm", "session"] } },
    });
    assert.deepEqual(config.routes.haiku.to, ["glm", "session"]);
    assert.deepEqual(config.routes.sonnet.to, ["alternates", "session"]);
  });
});

describe("validating a table with the new kinds", () => {
  const table = (targets) => ({
    targets: { session: { kind: "session" }, ...targets },
    routes: { unknown: { to: ["session"] } },
  });

  it("accepts session, alternates, a Z.ai target and an Anthropic profile", () => {
    const result = validateRouteTable(
      table({
        all: { kind: "alternates" },
        glm: { kind: "zai", model: "latest" },
        any: { kind: "anthropic", profile: "auto" },
        me: { kind: "anthropic", profile: "work" },
      }),
      { profiles: ["work"] },
    );
    assert.equal(result.ok, true);
  });

  it("refuses an endpoint target at its kind, however well formed: a server is a profile now", () => {
    for (const entry of [
      { kind: "endpoint", url: "https://h:8000", model: "m", contextWindow: 8000, tools: true, classes: ["sonnet"] },
      { kind: "endpoint", url: "h:8000", model: " " },
    ]) {
      const bad = validateRouteTable(table({ e: entry }));
      assert.equal(bad.ok, false);
      assert.deepEqual(
        bad.errors.map((one) => one.path),
        ["targets.e.kind"],
        JSON.stringify(entry),
      );
      assert.match(bad.errors[0].message, /^kind is session, anthropic, zai or alternates$/u);
    }
  });

  it("names the four kinds when one is wrong", () => {
    const bad = validateRouteTable(table({ x: { kind: "openai" } }));
    assert.match(bad.errors[0].message, /session, anthropic, zai or alternates/u);
  });

  it("still validates a Z.ai target's model and an Anthropic profile", () => {
    const targets = { g: { kind: "zai" }, a: { kind: "anthropic", profile: "ghost" } };
    const bad = validateRouteTable(table(targets), { profiles: ["work"] });
    assert.deepEqual(
      bad.errors.map((one) => one.path),
      ["targets.g.model", "targets.a.profile"],
    );
  });
});

describe("a local server's URL as the registry reads it", () => {
  const model = { id: "m", contextWindow: 8192, tools: true };
  const write = async (env, url) => {
    await mkdir(env.ZCLAUDE_HOME, { recursive: true });
    await writeFile(
      registryPath(env),
      JSON.stringify({ version: 1, profiles: { ml: { provider: "vllm", url, model, network: "lan" } } }),
    );
  };

  it("has its trailing slashes trimmed, so every probe is <url>/v1/models and never <url>//v1/models", async () => {
    const home = await tempHome();
    try {
      const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude") };
      await write(env, "http://ml.lan:8003///");
      assert.equal((await getRegistered("ml", env)).url, "http://ml.lan:8003");
    } finally {
      await home.cleanup();
    }
  });

  it("is trimmed cheaply however many slashes it carries", async () => {
    const home = await tempHome();
    try {
      const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude") };
      await write(env, `http://ml.lan:8003/a${"/".repeat(200_000)}`);
      const started = Date.now();
      assert.equal((await getRegistered("ml", env)).url, "http://ml.lan:8003/a");
      assert.ok(Date.now() - started < 500);
    } finally {
      await home.cleanup();
    }
  });
});
