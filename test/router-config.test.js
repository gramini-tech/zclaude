/* eslint-disable unicorn/prefer-https -- the fake LAN endpoints are plain http, as vLLM is */
// Version 2 of the route table: new target kinds, the Anthropic mode, and what
// an older table keeps and loses.

import assert from "node:assert/strict";
import { join } from "node:path";
import { describe, it } from "node:test";

import {
  ALTERNATE_CLASSES,
  ANTHROPIC_MODES,
  CONFIG_VERSION,
  DEFAULT_ROUTER_CONFIG,
  loadRouterConfig,
  withoutTrailingSlashes,
  writeRouterConfig,
} from "../src/router/config.js";
import { candidatesFor, validateRouteTable } from "../src/router/table.js";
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
    assert.deepEqual(ALTERNATE_CLASSES, ["sonnet", "haiku"]);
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

  it("reads an endpoint with its url trimmed, model, window, tools and classes", async () => {
    const { config, ok } = await load({
      version: 2,
      targets: {
        vllm: {
          kind: "endpoint",
          url: "http://ml.gramini.lan:8000///",
          model: " qwen3 ",
          contextWindow: 65_536,
          tools: true,
          classes: ["sonnet", "bogus"],
        },
      },
    });
    assert.deepEqual(config.targets.vllm, {
      kind: "endpoint",
      url: "http://ml.gramini.lan:8000",
      model: "qwen3",
      contextWindow: 65_536,
      tools: true,
      classes: ["sonnet"],
    });
    assert.equal(ok, true);
  });

  it("defaults an endpoint to sonnet and haiku, no tools and an unknown window", async () => {
    const { config } = await load({ version: 2, targets: { e: { kind: "endpoint", url: "https://h/", model: "m" } } });
    assert.deepEqual(config.targets.e, {
      kind: "endpoint",
      url: "https://h",
      model: "m",
      contextWindow: null,
      tools: false,
      classes: ["sonnet", "haiku"],
    });
  });

  it("treats tools as true only when exactly true, and refills an empty class list", async () => {
    const { config } = await load({
      version: 2,
      targets: { e: { kind: "endpoint", url: "http://h", model: "m", tools: "yes", contextWindow: -5, classes: [] } },
    });
    assert.equal(config.targets.e.tools, false);
    assert.equal(config.targets.e.contextWindow, null);
    assert.deepEqual(config.targets.e.classes, ["sonnet", "haiku"]);
  });

  for (const [why, entry] of [
    ["has no url", { kind: "endpoint", model: "m" }],
    ["has no model", { kind: "endpoint", url: "http://h" }],
    ["has a blank model", { kind: "endpoint", url: "http://h", model: "  " }],
    ["is not http", { kind: "endpoint", url: "ftp://h", model: "m" }],
    ["is not a url", { kind: "endpoint", url: "not a url", model: "m" }],
  ]) {
    it(`drops an endpoint that ${why}, and says so`, async () => {
      const { config, warnings, ok } = await load({ version: 2, targets: { bad: entry } });
      assert.equal(config.targets.bad, undefined);
      assert.ok(warnings.some((warning) => warning.includes('endpoint "bad"')));
      assert.equal(ok, false);
    });
  }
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
      targets: { vllm: { kind: "endpoint", url: "http://h", model: "m" } },
      routes: { haiku: { to: ["vllm", "session"] } },
    });
    assert.deepEqual(config.routes.haiku.to, ["vllm", "session"]);
    assert.deepEqual(config.routes.sonnet.to, ["alternates", "session"]);
  });
});

describe("validating a table with the new kinds", () => {
  const table = (targets) => ({
    targets: { session: { kind: "session" }, ...targets },
    routes: { unknown: { to: ["session"] } },
  });

  it("accepts session, alternates and a well-formed endpoint", () => {
    const result = validateRouteTable(
      table({ all: { kind: "alternates" }, e: { kind: "endpoint", url: "https://h:8000", model: "m" } }),
    );
    assert.equal(result.ok, true);
  });

  it("names each problem of an endpoint at its own field", () => {
    const bad = validateRouteTable(table({ e: { kind: "endpoint", url: "h:8000", model: " " } }));
    assert.deepEqual(
      bad.errors.map((one) => one.path),
      ["targets.e.url", "targets.e.model"],
    );
  });

  it("names the five kinds when one is wrong", () => {
    const bad = validateRouteTable(table({ x: { kind: "openai" } }));
    assert.match(bad.errors[0].message, /session, anthropic, zai, endpoint or alternates/u);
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

describe("trailing slashes", () => {
  it("are removed from the end only, and cheaply", () => {
    assert.equal(withoutTrailingSlashes("http://h:1///"), "http://h:1");
    assert.equal(withoutTrailingSlashes("http://h/a/b/"), "http://h/a/b");
    const started = Date.now();
    withoutTrailingSlashes(`a${"/".repeat(200_000)}b`);
    assert.ok(Date.now() - started < 500);
  });
});
