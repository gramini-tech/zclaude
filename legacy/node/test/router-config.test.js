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

describe("the Anthropic mode", () => {
  it("reads sticky and balanced, falls back to sticky, and draws no warning", async () => {
    const balanced = await load({ version: 2, anthropic: "balanced" });
    assert.equal(balanced.config.anthropic, "balanced");
    assert.deepEqual(balanced.warnings, []);
    assert.equal((await load({ version: 2, anthropic: "rotate" })).config.anthropic, "sticky");
    assert.equal((await load({ version: 2 })).config.anthropic, "sticky");
  });
});

describe("a table of another version", () => {
  it("is not read at all: the defaults stand, and the warning says how to write a current one", async () => {
    for (const version of [1, 3, undefined]) {
      const { config, warnings, ok } = await load({
        version,
        targets: { glm: { kind: "zai", model: "latest" } },
        routes: { opus: { to: ["glm"] } },
      });
      assert.equal(ok, false);
      assert.deepEqual(config.routes, DEFAULT_ROUTER_CONFIG.routes);
      assert.equal(config.targets.glm, undefined, "nothing of it is kept");
      assert.equal(warnings.length, 1, warnings.join(" | "));
      assert.match(warnings[0], /router config --init/u);
    }
  });

  it("drops a target of a kind the router does not have", async () => {
    const { config, warnings } = await load({ version: 2, targets: { vllm: { kind: "endpoint", url: "http://x" } } });
    assert.equal(config.targets.vllm, undefined);
    assert.match(warnings[0], /target "vllm" has no usable kind/u);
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
