/* eslint-disable unicorn/prefer-https -- the fake LAN servers are plain http, as vLLM is */
// The router's three promises, end to end through the handler with the real
// selector, real affinity and real token cache, and fake upstreams:
//
//   1. Anthropic-bound requests in sticky mode carry the session's own
//      Authorization untouched, and balanced mode spreads the main agent by room.
//   2. Sonnet and haiku requests go to alternates (your own model servers
//      first, the closest equivalence before the rest, then each Z.ai profile's
//      GLM) only when they fit, fall back to the session on any refusal, and
//      stick to whoever answered.
//   3. The binding lives as long as the prompt cache it protects, and survives
//      a restart.
//
// No sockets: the handler takes its fetch from `deps`, and the health probe of
// a server takes the same one. The servers are local profiles in the temporary
// ZCLAUDE_HOME (`account add <name> --provider vllm`), which is where the
// selector reads them from: nothing about them is in the route table.

import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { describe, it, mock } from "node:test";

import { putRegistered } from "../src/profiles/registry.js";
import { cacheTtlOf, createAffinity } from "../src/router/affinity.js";
import { classifyRequest } from "../src/router/classify.js";
import { DEFAULT_ROUTER_CONFIG } from "../src/router/config.js";
import { createTokenCache } from "../src/router/credentials.js";
import { handleMessages } from "../src/router/handler.js";
import { QUOTA_HEADERS } from "../src/router/retry.js";
import { createSelector, ENDPOINT_HEALTH_MS } from "../src/router/select.js";
import { tempHome } from "./helpers.js";
import { collectingResponse, fakeRequest, fakeUpstream, sseBody, streamingResponse } from "./router-fixtures.js";

const NOW = 1_800_000_000_000;
const MINUTE = 60_000;
const ANTHROPIC = "https://api.anthropic.com";
const ZAI = "https://api.z.ai/api/anthropic";
const VLLM = "http://vllm.test:8000";
const SPARK = "http://spark.test:8000";
const CLIENT_AUTH = "Bearer sk-ant-oat-the-clients-own-login";

/** A local model server as its profile records it: one model and the class it stands in for. */
const server = (url, { model, contextWindow = 32_768, tools = false, equivalent = "sonnet" } = {}) => ({
  url,
  model: { id: model ?? (url === VLLM ? "qwen-vllm" : "qwen-spark"), contextWindow, tools },
  equivalent,
});
const THIRD = "http://third.test:8000";

const cacheMark = { type: "ephemeral" };
const hourMark = { type: "ephemeral", ttl: "1h" };

/** An inventory account, in the shape `rank` expects. */
const account = (name, fiveHour) => ({
  name,
  provider: "anthropic",
  registered: true,
  accountUuid: `uuid-${name}`,
  organizationUuid: "org-1",
  weight: 5,
  tier: "default_claude_max_5x",
  refreshExpired: false,
  quarantined: false,
  state: "ok",
  sessions: 0,
  windows: { fiveHour: { pct: fiveHour, resetsAt: null }, weekly: { pct: 10, resetsAt: null }, scoped: [] },
});

/** A body shaped like Claude Code's: a system prompt, a first user turn, cache breakpoints, metadata. */
const body = ({ model = "claude-sonnet-5", tools, mark = cacheMark, turns = 1, system = "cwd: /work/repo" } = {}) => {
  const messages = [{ role: "user", content: [{ type: "text", text: "summarise the repo", cache_control: mark }] }];
  for (let i = 1; i < turns; i += 1) {
    messages.push({ role: "assistant", content: "ok" }, { role: "user", content: `and then ${i}` });
  }
  return JSON.stringify({
    model,
    stream: true,
    max_tokens: 1024,
    metadata: { user_id: "user_abc" },
    system: [{ type: "text", text: system, cache_control: mark }],
    ...(tools && { tools }),
    messages,
  });
};
const TOOLS = [{ name: "Read", input_schema: { type: "object" } }];

/** A machine with the named profiles registered, and a clock the test can move. */
async function world({
  servers = {},
  zai = [],
  anthropic = [],
  mode = "sticky",
  rules = [],
  affinity,
  routes = {},
  targets = {},
} = {}) {
  const home = await tempHome();
  const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude"), USER: "tester" };
  for (const [provider, names] of [
    ["zai", zai],
    ["anthropic", anthropic.map((one) => one.name)],
  ]) {
    for (const name of names) {
      const dir = join(home.dir, ".zclaude", "profiles", name, "home");
      await mkdir(dir, { recursive: true });
      await putRegistered({ name, provider, dir }, env);
    }
  }
  // In the order given, which is the order the selector lists servers of one
  // class in.
  for (const [name, spec] of Object.entries(servers)) {
    await putRegistered({ name, provider: "vllm", network: "machine", ...spec }, env);
  }
  const clock = { now: NOW };
  const fetchImpl = fakeUpstream([
    ...rules,
    ...Object.values(servers).map((one) => ({
      when: `${one.url}/v1/models`,
      reply: () => Response.json({ data: [] }),
    })),
    ...Object.values(servers).map((one) => ({
      when: `${one.url}/v1/messages`,
      reply: () => streamingResponse(sseBody({ model: one.model.id })),
    })),
    { when: ZAI, reply: () => streamingResponse(sseBody({ model: "glm-current" })) },
    { when: ANTHROPIC, reply: () => streamingResponse(sseBody({ model: "claude-from-anthropic" })) },
  ]);
  const selector = createSelector({
    env,
    fetchImpl,
    intervalMs: 0,
    inventoryImpl: async () => ({ accounts: anthropic }),
  });
  await selector.refresh({ now: clock.now, force: true });
  const real = createTokenCache({ env });
  const recorded = [];
  const deps = {
    config: {
      ...DEFAULT_ROUTER_CONFIG,
      anthropic: mode,
      targets: { ...DEFAULT_ROUTER_CONFIG.targets, ...targets },
      routes: { ...DEFAULT_ROUTER_CONFIG.routes, ...routes },
      hold: { enabled: false, ceilingMs: 0, pollMs: 5000 },
    },
    selector,
    // The real cache answers the session and a server (no token is read for
    // either); the rest are canned so no Keychain is touched.
    tokens: {
      tokenFor: (target, options) => {
        if (target.kind === "zai") return Promise.resolve({ state: "ok", value: "zai-key", detail: null });
        if (target.kind === "anthropic")
          return Promise.resolve({ state: "ok", value: `oat-${target.record.name}`, detail: null });
        return real.tokenFor(target, options);
      },
      invalidate: () => {},
      size: () => 0,
    },
    catalogue: {
      list: async () => ({ provider: "zai", models: [], source: "live" }),
      resolve: (selectorText) => ({ id: selectorText === "latest:fast" ? "glm-flash" : "glm-current", detail: null }),
    },
    ledger: {
      record: (entry) => {
        recorded.push(entry);
      },
    },
    affinity: affinity ?? createAffinity(),
    bases: { anthropicBase: ANTHROPIC, zaiBase: ZAI },
    env,
    now: () => clock.now,
    waitImpl: async () => {},
    fetchImpl,
  };
  return { home, env, clock, fetchImpl, selector, deps, recorded };
}

async function send(w, { text, headers = { authorization: CLIENT_AUTH, "x-zclaude-token": "router-secret" } }) {
  const out = collectingResponse();
  await handleMessages({ req: fakeRequest({ body: text, headers }), res: out.res, path: "/v1/messages", deps: w.deps });
  return out;
}

const callsTo = (w, base) => w.fetchImpl.calls.filter((call) => call.url.startsWith(base));
const messagesTo = (w, base) => callsTo(w, base).filter((call) => call.url.endsWith("/v1/messages"));

describe("sticky: the main agent keeps the session's own login", () => {
  it("sends opus to Anthropic with exactly the client's Authorization and none of ours", async () => {
    const w = await world();
    try {
      const out = await send(w, {
        text: body({ model: "claude-opus-5" }),
        headers: {
          authorization: CLIENT_AUTH,
          "x-zclaude-token": "router-secret",
          "x-zclaude-profile": "work",
          "anthropic-beta": "oauth-2025-04-20,fine-grained-tool-streaming-2025-05-14",
        },
      });
      assert.equal(out.status(), 200);
      const [call] = messagesTo(w, ANTHROPIC);
      assert.equal(call.authorization, CLIENT_AUTH, "byte for byte what the client sent");
      assert.equal(call.headers.get("x-api-key"), null);
      assert.equal(call.headers.get("x-zclaude-token"), null, "our token never leaves the machine");
      assert.equal(call.headers.get("x-zclaude-profile"), null);
      assert.equal(call.headers.get("anthropic-beta"), "oauth-2025-04-20,fine-grained-tool-streaming-2025-05-14");
      assert.equal(call.json.model, "claude-opus-5", "no rewrite for the main agent");
      assert.ok(call.json.system[0].cache_control, "and its prompt-cache breakpoints stay");
      assert.equal(out.headers()["x-zclaude-target"], "session/own login");
      assert.equal(w.recorded[0].via, "own login");
    } finally {
      await w.home.cleanup();
    }
  });

  it("passes an x-api-key client through as well, with no Bearer invented", async () => {
    const w = await world();
    try {
      await send(w, {
        text: body({ model: "claude-opus-5" }),
        headers: { "x-api-key": "sk-ant-api-client", "x-zclaude-token": "router-secret" },
      });
      const [call] = messagesTo(w, ANTHROPIC);
      assert.equal(call.headers.get("x-api-key"), "sk-ant-api-client");
      assert.equal(call.authorization, null);
    } finally {
      await w.home.cleanup();
    }
  });

  it("files the quota headers of a session response under the profile the session started on", async () => {
    const resetAt = Math.floor(NOW / 1000) + 1800;
    const w = await world({
      rules: [
        {
          when: ANTHROPIC,
          reply: () =>
            streamingResponse(sseBody(), {
              headers: {
                [QUOTA_HEADERS.fiveHour]: "42",
                [QUOTA_HEADERS.weekly]: "7",
                [QUOTA_HEADERS.reset]: String(resetAt),
              },
            }),
        },
      ],
    });
    try {
      const observed = [];
      const asked = [];
      w.deps.recordForProfile = async (name) => {
        asked.push(name);
        return name ? { name, provider: "anthropic", dir: `/x/${name}` } : null;
      };
      w.deps.observeUsage = async (record, reading) => {
        observed.push({ record, reading });
      };
      await send(w, {
        text: body({ model: "claude-opus-5" }),
        headers: { authorization: CLIENT_AUTH, "x-zclaude-token": "t", "x-zclaude-profile": "work" },
      });
      assert.deepEqual(asked, ["work"]);
      assert.equal(observed[0].record.name, "work");
      assert.equal(observed[0].reading.fiveHour.pct, 42);

      // A session that names no profile files nothing rather than guessing.
      observed.length = 0;
      await send(w, {
        text: body({ model: "claude-opus-5" }),
        headers: { authorization: CLIENT_AUTH, "x-zclaude-token": "t" },
      });
      assert.deepEqual(observed, []);
    } finally {
      await w.home.cleanup();
    }
  });
});

describe("balanced: the main agent follows the room", () => {
  it("spreads opus to the account with most room, with that account's login rather than the client's", async () => {
    const w = await world({ mode: "balanced", anthropic: [account("full", 92), account("roomy", 8)] });
    try {
      const out = await send(w, { text: body({ model: "claude-opus-5" }) });
      assert.equal(out.status(), 200);
      const [call] = messagesTo(w, ANTHROPIC);
      assert.equal(call.authorization, "Bearer oat-roomy");
      assert.equal(w.recorded[0].via, "roomy");
    } finally {
      await w.home.cleanup();
    }
  });

  it("steers off an account nearing its limit as the numbers move", async () => {
    const accounts = [account("a", 10), account("b", 60)];
    const w = await world({ mode: "balanced", anthropic: accounts });
    try {
      await send(w, { text: body({ model: "claude-opus-5", system: "cwd: /one" }) });
      assert.equal(messagesTo(w, ANTHROPIC).at(-1).authorization, "Bearer oat-a");
      accounts[0] = account("a", 97);
      accounts[1] = account("b", 20);
      await w.selector.refresh({ now: w.clock.now, force: true });
      await send(w, { text: body({ model: "claude-opus-5", system: "cwd: /two" }) });
      assert.equal(messagesTo(w, ANTHROPIC).at(-1).authorization, "Bearer oat-b");
    } finally {
      await w.home.cleanup();
    }
  });

  it("keeps a conversation on the account that holds its cache even when another has more room", async () => {
    const accounts = [account("a", 10), account("b", 60)];
    const w = await world({ mode: "balanced", anthropic: accounts });
    try {
      await send(w, { text: body({ model: "claude-opus-5", turns: 1 }) });
      accounts[0] = account("a", 70);
      accounts[1] = account("b", 5);
      await w.selector.refresh({ now: w.clock.now, force: true });
      await send(w, { text: body({ model: "claude-opus-5", turns: 2 }) });
      const used = messagesTo(w, ANTHROPIC).map((call) => call.authorization);
      assert.deepEqual(used, ["Bearer oat-a", "Bearer oat-a"], "same conversation, same account");
    } finally {
      await w.home.cleanup();
    }
  });

  it("does not read other accounts at all in sticky mode", async () => {
    const w = await world({ mode: "sticky", anthropic: [account("roomy", 1)] });
    try {
      await send(w, { text: body({ model: "claude-opus-5" }) });
      assert.equal(messagesTo(w, ANTHROPIC)[0].authorization, CLIENT_AUTH);
    } finally {
      await w.home.cleanup();
    }
  });
});

describe("alternates: sonnet and haiku go to your own servers first", () => {
  it("sends a tool-less sonnet request to the server with its model, no cache_control and no metadata", async () => {
    const vllm = server(VLLM);
    const w = await world({ servers: { vllm } });
    try {
      const out = await send(w, { text: body() });
      assert.equal(out.status(), 200);
      assert.equal(messagesTo(w, ANTHROPIC).length, 0, "the session was not needed");
      const [call] = messagesTo(w, VLLM);
      assert.equal(call.url, `${VLLM}/v1/messages`);
      assert.equal(call.json.model, "qwen-vllm");
      assert.doesNotMatch(call.body, /cache_control/u);
      assert.equal(call.json.metadata, undefined);
      assert.equal(call.json.system[0].text, "cwd: /work/repo", "the system prompt itself is untouched");
      assert.equal(call.authorization, null, "a server with no token gets no credential");
      assert.equal(call.headers.get("anthropic-beta"), null);
      assert.equal(call.headers.get("x-zclaude-token"), null);
      assert.equal(w.recorded[0].via, "vllm");
      assert.equal(out.headers()["x-zclaude-model"] ?? "", "claude-sonnet-5");
    } finally {
      await w.home.cleanup();
    }
  });

  it("keeps the second request of the conversation on the same server even when another is listed first again", async () => {
    const w = await world({
      servers: { vllm: server(VLLM), spark: server(SPARK) },
      rules: [{ when: `${SPARK}/v1/models`, times: 1, reply: () => new Response("down", { status: 503 }) }],
    });
    try {
      // Both stand in for sonnet, so the registry's order (by name) puts spark
      // first. Spark is down for the first request, so vllm answers and holds
      // the conversation.
      await send(w, { text: body({ turns: 1 }) });
      assert.equal(messagesTo(w, VLLM).length, 1);
      assert.equal(messagesTo(w, SPARK).length, 0);

      // Past the health window spark is up again and first again, but the
      // conversation's context is on vllm.
      w.clock.now += ENDPOINT_HEALTH_MS + 1000;
      await send(w, { text: body({ turns: 2 }) });
      assert.equal(messagesTo(w, VLLM).length, 2, "affinity moved vllm to the front");
      assert.equal(messagesTo(w, SPARK).length, 0);

      // A different conversation is not held by it, so the order applies.
      await send(w, { text: body({ turns: 1, system: "cwd: /another/repo" }) });
      assert.equal(messagesTo(w, SPARK).length, 1);
    } finally {
      await w.home.cleanup();
    }
  });

  it("sends haiku the same way as sonnet", async () => {
    const w = await world({ servers: { vllm: server(VLLM) } });
    try {
      await send(w, { text: body({ model: "claude-haiku-4-5" }) });
      assert.equal(messagesTo(w, VLLM).length, 1);
      assert.equal(w.recorded[0].klass, "haiku");
    } finally {
      await w.home.cleanup();
    }
  });

  it("sends a sonnet request with tools to the session when the server does not parse tool calls", async () => {
    const w = await world({ servers: { vllm: server(VLLM) } });
    try {
      const out = await send(w, { text: body({ tools: TOOLS }) });
      assert.equal(out.status(), 200);
      assert.equal(callsTo(w, VLLM).length, 0, "not even probed: the refusal comes before the health check");
      const [call] = messagesTo(w, ANTHROPIC);
      assert.equal(call.authorization, CLIENT_AUTH);
      assert.equal(call.json.model, "claude-sonnet-5", "the session gets the model the client asked for");
      assert.ok(call.json.metadata, "and its metadata");
    } finally {
      await w.home.cleanup();
    }
  });

  it("offers a tool-parsing server the same request", async () => {
    const w = await world({ servers: { vllm: server(VLLM, { tools: true }) } });
    try {
      await send(w, { text: body({ tools: TOOLS }) });
      assert.equal(messagesTo(w, VLLM).length, 1);
      assert.equal(messagesTo(w, ANTHROPIC).length, 0);
    } finally {
      await w.home.cleanup();
    }
  });

  it("sends a request that would not fit the server's context to the session", async () => {
    const w = await world({ servers: { vllm: server(VLLM, { contextWindow: 2000 }) } });
    try {
      // 1024 max_tokens plus about 6000 bytes / 3.7 is past 2000.
      await send(w, { text: body({ system: "x".repeat(6000) }) });
      assert.equal(callsTo(w, VLLM).length, 0);
      assert.equal(messagesTo(w, ANTHROPIC).length, 1);
    } finally {
      await w.home.cleanup();
    }
  });

  it("sizes a request by the body a server would receive, without its thinking blocks, worked out once per request", async () => {
    const BIG = "signature-text ".repeat(1500);
    const withAssistant = (block, system) =>
      JSON.stringify({
        model: "claude-sonnet-5",
        stream: true,
        max_tokens: 1024,
        system: [{ type: "text", text: system }],
        messages: [
          { role: "user", content: "go on" },
          { role: "assistant", content: [block] },
          { role: "user", content: "again" },
        ],
      });
    const thinking = withAssistant({ type: "thinking", thinking: BIG, signature: BIG }, "cwd: /thinking");
    const plain = withAssistant({ type: "text", text: BIG }, "cwd: /plain");
    // Three servers of one class, so the size is asked of the selector three
    // times; each has room for the request without its thinking and none for it with.
    const narrow = { contextWindow: 2000 };
    const w = await world({
      servers: { a: server(VLLM, narrow), b: server(SPARK, narrow), c: server(THIRD, narrow) },
    });
    // How many times a Messages body is serialised: once to measure it, once to send it.
    let serialised = 0;
    const { stringify } = JSON;
    const counted = mock.method(JSON, "stringify", (value, ...rest) => {
      if (Array.isArray(value?.messages)) serialised += 1;
      return stringify(value, ...rest);
    });
    try {
      assert.ok(Buffer.byteLength(thinking) > 3.7 * (2000 - 1024), "the whole body would not fit");
      const out = await send(w, { text: thinking });
      assert.equal(out.status(), 200);
      assert.equal(out.headers()["x-zclaude-target"], "a", "the first server by name took it");
      assert.equal(serialised, 2, "measured once for three asks, then serialised once to send");

      const refused = await send(w, { text: plain });
      assert.equal(refused.status(), 200);
      assert.equal(refused.headers()["x-zclaude-target"], "session/own login", "the same text as content is too big");
      assert.equal(messagesTo(w, VLLM).length, 1, "and no server was sent it");
    } finally {
      counted.mock.restore();
      await w.home.cleanup();
    }
  });

  it("default routes never send opus to a server, whatever class it stands in for", async () => {
    const w = await world({
      servers: {
        vllm: server(VLLM, { tools: true, equivalent: "opus" }),
        spark: server(SPARK, { equivalent: "fable" }),
      },
    });
    try {
      const out = await send(w, { text: body({ model: "claude-opus-5" }) });
      assert.equal(out.status(), 200);
      assert.equal(callsTo(w, VLLM).length, 0, "not even probed");
      assert.equal(callsTo(w, SPARK).length, 0);
      assert.equal(messagesTo(w, ANTHROPIC)[0].authorization, CLIENT_AUTH);
    } finally {
      await w.home.cleanup();
    }
  });
});

describe("alternates: a server answers its own class and every class below it", () => {
  // The registry lists profiles by name, which is the order among servers of
  // one class. The names are chosen so that name order is the reverse of class
  // order: only the selector's own sort puts the closest equivalence first.
  const listed = ["alpha", "mid", "zeta"];
  const three = () => ({
    alpha: server(VLLM),
    mid: server(THIRD, { model: "qwen-big", equivalent: "opus" }),
    zeta: server(SPARK, { equivalent: "haiku" }),
  });
  /** The fetch answers for a server that is not registered when the world is built. */
  const VLLM_RULES = [
    { when: `${VLLM}/v1/models`, reply: () => Response.json({ data: [] }) },
    { when: `${VLLM}/v1/messages`, reply: () => streamingResponse(sseBody({ model: "qwen-vllm" })) },
  ];
  /** Every place the class could go, best first. */
  const order = async (w, klass) => {
    const { target, rest } = await w.selector.choose({
      candidates: [{ name: "alternates", kind: "alternates" }],
      klass,
      now: w.clock.now,
      request: { klass },
    });
    return [target, ...rest];
  };

  it("lists the closest equivalence first, whatever order they were registered in", async () => {
    const w = await world({ servers: three() });
    try {
      assert.deepEqual(
        w.selector.snapshot().local.map((one) => one.name),
        listed,
        "the snapshot carries them, by name",
      );
      assert.equal(w.selector.snapshot().local[0].provider, "vllm");
      assert.deepEqual(
        (await order(w, "haiku")).map((one) => one.name),
        ["zeta", "alpha", "mid"],
      );
      assert.deepEqual(
        (await order(w, "sonnet")).map((one) => one.name),
        ["alpha", "mid"],
      );
      assert.deepEqual(
        (await order(w, "opus")).map((one) => one.name),
        ["mid"],
      );
    } finally {
      await w.home.cleanup();
    }
  });

  it("sends a haiku request to the haiku-equivalent server before a sonnet-equivalent one", async () => {
    const w = await world({ servers: three() });
    try {
      const out = await send(w, { text: body({ model: "claude-haiku-4-5", system: "cwd: /haiku" }) });
      assert.equal(out.status(), 200);
      assert.equal(out.headers()["x-zclaude-target"], "zeta");
      assert.equal(messagesTo(w, SPARK).length, 1, "the closest class answers");
      assert.equal(messagesTo(w, VLLM).length, 0);
      assert.equal(messagesTo(w, THIRD).length, 0);
      assert.equal(messagesTo(w, ANTHROPIC).length, 0);
      assert.equal(w.recorded[0].model, "qwen-spark", "the server's own model");
    } finally {
      await w.home.cleanup();
    }
  });

  it("sends a sonnet request past the haiku-equivalent server without probing it, to the sonnet-equivalent one", async () => {
    const w = await world({ servers: three() });
    try {
      const out = await send(w, { text: body({ system: "cwd: /sonnet" }) });
      assert.equal(out.headers()["x-zclaude-target"], "alpha");
      assert.equal(callsTo(w, SPARK).length, 0, "a lower class is not a candidate and is not asked if it is up");
      assert.equal(messagesTo(w, VLLM).length, 1);
    } finally {
      await w.home.cleanup();
    }
  });

  it("falls from a haiku-equivalent server that refuses to the sonnet-equivalent one, then the session", async () => {
    const w = await world({
      servers: three(),
      rules: [{ when: `${SPARK}/v1/messages`, reply: () => new Response("too long", { status: 400 }) }],
    });
    try {
      const out = await send(w, { text: body({ model: "claude-haiku-4-5", system: "cwd: /fallback" }) });
      assert.equal(out.status(), 200);
      const order = w.fetchImpl.calls.filter((call) => call.url.endsWith("/v1/messages")).map((call) => call.url);
      assert.deepEqual(
        order,
        [`${SPARK}/v1/messages`, `${VLLM}/v1/messages`],
        "the opus-equivalent server is last in the chain",
      );
      assert.equal(out.headers()["x-zclaude-target"], "alpha");
      assert.equal(w.recorded[0].attempts, 2);
    } finally {
      await w.home.cleanup();
    }
  });

  it("sends opus to an opus-equivalent server, past a sonnet-equivalent one, only where opus is routed to the alternates", async () => {
    const w = await world({
      servers: { vllm: server(VLLM), spark: server(SPARK, { equivalent: "opus" }) },
      routes: { opus: { to: ["alternates", "session"] } },
    });
    try {
      const out = await send(w, { text: body({ model: "claude-opus-5" }) });
      assert.equal(out.status(), 200);
      assert.equal(out.headers()["x-zclaude-target"], "spark");
      assert.equal(callsTo(w, VLLM).length, 0, "a sonnet-equivalent server is skipped for opus, unprobed");
      assert.equal(messagesTo(w, SPARK).length, 1);
      assert.equal(messagesTo(w, ANTHROPIC).length, 0);
    } finally {
      await w.home.cleanup();
    }
  });

  it("offers what the profile recorded: the model, its context window and whether it parses tools", async () => {
    const w = await world({
      servers: {
        vllm: server(VLLM, { model: "qwen3-32b", contextWindow: 8192, tools: true, equivalent: "sonnet" }),
      },
    });
    try {
      const [chosen] = await order(w, "sonnet");
      assert.equal(chosen.kind, "endpoint");
      assert.equal(chosen.url, VLLM);
      assert.equal(chosen.model, "qwen3-32b");
      assert.equal(chosen.contextWindow, 8192);
      assert.equal(chosen.tools, true);
      assert.equal(chosen.record, null, "a server has no login");
    } finally {
      await w.home.cleanup();
    }
  });

  it("finds a server registered after the router started at its next snapshot, and not before", async () => {
    const w = await world({ rules: VLLM_RULES });
    try {
      await send(w, { text: body({ system: "cwd: /before" }) });
      assert.equal(messagesTo(w, ANTHROPIC).length, 1);

      await putRegistered({ name: "late", provider: "vllm", ...server(VLLM) }, w.env);
      await send(w, { text: body({ system: "cwd: /still-before" }) });
      assert.equal(messagesTo(w, VLLM).length, 0, "the last snapshot stands until it is taken again");

      await w.selector.refresh({ now: w.clock.now, force: true });
      await send(w, { text: body({ system: "cwd: /after" }) });
      assert.equal(messagesTo(w, VLLM).length, 1);
      assert.equal(messagesTo(w, ANTHROPIC).length, 2, "the two earlier requests and no more");
    } finally {
      await w.home.cleanup();
    }
  });

  it("reads servers from the registry only: an endpoint entry in the table itself routes nothing", async () => {
    const stale = { kind: "endpoint", url: SPARK, model: "old", contextWindow: 8192, tools: true, classes: ["sonnet"] };
    const w = await world({
      servers: { vllm: server(VLLM) },
      targets: { ...DEFAULT_ROUTER_CONFIG.targets, old: stale },
    });
    try {
      const out = await send(w, { text: body({ system: "cwd: /table" }) });
      assert.equal(out.headers()["x-zclaude-target"], "vllm");
      assert.equal(callsTo(w, SPARK).length, 0);
      assert.equal(
        w.selector.snapshot().local.length,
        1,
        "the snapshot holds registered servers, and the table's entry is not one",
      );
    } finally {
      await w.home.cleanup();
    }
  });
});

describe("alternates: a refusal moves on to the session in the same request", () => {
  it("falls back when the server answers 400, and the client sees the session's answer", async () => {
    const w = await world({
      servers: { vllm: server(VLLM) },
      rules: [
        {
          when: `${VLLM}/v1/messages`,
          reply: () => new Response('{"error":"max_tokens too large"}', { status: 400 }),
        },
      ],
    });
    try {
      const out = await send(w, { text: body() });
      assert.equal(out.status(), 200);
      assert.equal(out.writeHeadCalls(), 1);
      assert.match(out.text(), /claude-from-anthropic/u, "the body is the session's, not the server's 400");
      assert.equal(messagesTo(w, VLLM).length, 1);
      assert.equal(messagesTo(w, ANTHROPIC)[0].authorization, CLIENT_AUTH);
      assert.equal(w.recorded[0].attempts, 2);
      assert.equal(w.recorded[0].via, "own login");
      assert.deepEqual(w.selector.sittingOut(w.clock.now), [], "a refused request says nothing about the next one");
    } finally {
      await w.home.cleanup();
    }
  });

  it("falls back when the server cannot be reached, and sits it out so the next request does not wait on it", async () => {
    const w = await world({
      servers: { vllm: server(VLLM) },
      rules: [
        {
          when: `${VLLM}/v1/messages`,
          reply: () => {
            throw new TypeError("fetch failed");
          },
        },
      ],
    });
    try {
      const out = await send(w, { text: body() });
      assert.equal(out.status(), 200);
      assert.match(out.text(), /claude-from-anthropic/u);
      assert.equal(
        w.selector
          .sittingOut(w.clock.now)
          .map((one) => one.name)
          .join(","),
        "vllm",
      );
      assert.match(w.selector.sittingOut(w.clock.now)[0].why, /could not be reached/u);

      const before = messagesTo(w, VLLM).length;
      await send(w, { text: body({ system: "cwd: /elsewhere" }) });
      assert.equal(messagesTo(w, VLLM).length, before, "not tried again inside the minute");

      w.clock.now += MINUTE + 1000;
      assert.deepEqual(w.selector.sittingOut(w.clock.now), []);
    } finally {
      await w.home.cleanup();
    }
  });

  it("treats a 5xx like an unreachable server", async () => {
    const w = await world({
      servers: { vllm: server(VLLM) },
      rules: [{ when: `${VLLM}/v1/messages`, reply: () => new Response("boom", { status: 502 }) }],
    });
    try {
      await send(w, { text: body() });
      assert.equal(w.selector.sittingOut(w.clock.now)[0]?.name, "vllm");
      assert.equal(messagesTo(w, ANTHROPIC).length, 1);
    } finally {
      await w.home.cleanup();
    }
  });

  it("skips a server whose health check fails without sending it the request", async () => {
    const w = await world({
      servers: { vllm: server(VLLM) },
      rules: [{ when: `${VLLM}/v1/models`, reply: () => new Response("", { status: 500 }) }],
    });
    try {
      await send(w, { text: body() });
      assert.equal(messagesTo(w, VLLM).length, 0);
      assert.equal(messagesTo(w, ANTHROPIC).length, 1);
    } finally {
      await w.home.cleanup();
    }
  });

  it("goes server, then GLM, then the session, and the session still carries the client's login", async () => {
    const w = await world({
      servers: { vllm: server(VLLM) },
      zai: ["glm-account"],
      rules: [
        { when: `${VLLM}/v1/messages`, reply: () => new Response("no", { status: 400 }) },
        { when: ZAI, reply: () => new Response("no", { status: 400 }) },
      ],
    });
    try {
      const out = await send(w, { text: body() });
      assert.equal(out.status(), 200);
      const order = w.fetchImpl.calls.filter((call) => call.url.endsWith("/v1/messages")).map((call) => call.url);
      assert.deepEqual(order, [`${VLLM}/v1/messages`, `${ZAI}/v1/messages`, `${ANTHROPIC}/v1/messages`]);
      assert.equal(w.recorded[0].attempts, 3);
      assert.equal(messagesTo(w, ANTHROPIC)[0].authorization, CLIENT_AUTH);
    } finally {
      await w.home.cleanup();
    }
  });

  it("hands the session's own 400 back when even the session refuses", async () => {
    const w = await world({
      servers: { vllm: server(VLLM) },
      rules: [
        { when: `${VLLM}/v1/messages`, reply: () => new Response("no", { status: 400 }) },
        { when: ANTHROPIC, reply: () => new Response("bad", { status: 400 }) },
      ],
    });
    try {
      const out = await send(w, { text: body() });
      // A 400 from the session is the client's own error and is handed back.
      assert.equal(out.status(), 400);
      assert.equal(out.text(), "bad");
    } finally {
      await w.home.cleanup();
    }
  });
});

describe("alternates: a Z.ai profile's GLM stands in for sonnet and haiku", () => {
  it("sends sonnet to latest and haiku to latest:fast on the profile's key", async () => {
    const w = await world({ zai: ["glm-account"] });
    try {
      await send(w, { text: body() });
      await send(w, { text: body({ model: "claude-haiku-4-5", system: "cwd: /h" }) });
      const [sonnet, haiku] = messagesTo(w, ZAI);
      assert.equal(sonnet.json.model, "glm-current");
      assert.equal(haiku.json.model, "glm-flash");
      assert.equal(sonnet.authorization, "Bearer zai-key");
      assert.doesNotMatch(sonnet.body, /cache_control/u);
      assert.equal(sonnet.json.metadata, undefined);
      assert.equal(w.recorded[0].via, "glm-account");
      assert.equal(messagesTo(w, ANTHROPIC).length, 0);
    } finally {
      await w.home.cleanup();
    }
  });

  it("puts a server ahead of GLM", async () => {
    const w = await world({ servers: { vllm: server(VLLM) }, zai: ["glm-account"] });
    try {
      await send(w, { text: body() });
      assert.equal(messagesTo(w, VLLM).length, 1);
      assert.equal(messagesTo(w, ZAI).length, 0);
    } finally {
      await w.home.cleanup();
    }
  });

  it("falls back to the session when GLM says 5xx, and sits it out", async () => {
    const w = await world({
      zai: ["glm-account"],
      rules: [{ when: ZAI, reply: () => new Response("down", { status: 503 }) }],
    });
    try {
      const out = await send(w, { text: body() });
      assert.equal(out.status(), 200);
      assert.equal(messagesTo(w, ANTHROPIC)[0].authorization, CLIENT_AUTH);
      assert.equal(w.selector.sittingOut(w.clock.now)[0]?.name, "glm.glm-account");
    } finally {
      await w.home.cleanup();
    }
  });
});

describe("how long a conversation stays bound", () => {
  const key = (text) => classifyRequest(JSON.parse(text));

  it("holds a request with a one-hour cache_control for an hour", async () => {
    const w = await world({ servers: { vllm: server(VLLM) } });
    try {
      const text = body({ mark: hourMark });
      await send(w, { text });
      assert.equal(w.deps.affinity.get(key(text), NOW + 59 * MINUTE), "vllm");
      assert.equal(w.deps.affinity.get(key(text), NOW + 61 * MINUTE), null);
    } finally {
      await w.home.cleanup();
    }
  });

  it("holds one without it for five minutes", async () => {
    const w = await world({ servers: { vllm: server(VLLM) } });
    try {
      const text = body({ mark: cacheMark });
      await send(w, { text });
      assert.equal(w.deps.affinity.get(key(text), NOW + 4 * MINUTE), "vllm");
      // The get above slid nothing: get does not rebind, only a response does.
      assert.equal(w.deps.affinity.get(key(text), NOW + 6 * MINUTE), null);
    } finally {
      await w.home.cleanup();
    }
  });

  it("binds only on a 2xx", async () => {
    const w = await world({
      servers: { vllm: server(VLLM) },
      rules: [
        { when: `${VLLM}/v1/messages`, reply: () => new Response("no", { status: 400 }) },
        { when: ANTHROPIC, reply: () => new Response("bad", { status: 400 }) },
      ],
    });
    try {
      const text = body();
      await send(w, { text });
      assert.equal(w.deps.affinity.size(), 0, "nothing answered, so nothing holds the cache");
    } finally {
      await w.home.cleanup();
    }
  });

  it("binds the session's answer under the name the selector prefers it by", async () => {
    const w = await world();
    try {
      const text = body({ model: "claude-opus-5" });
      await send(w, { text });
      assert.equal(w.deps.affinity.get(key(text), NOW), "session");
    } finally {
      await w.home.cleanup();
    }
  });

  it("survives a restart: bindings are saved and a new affinity loads them", async () => {
    const dir = await tempHome();
    try {
      const file = join(dir.dir, "router", "affinity.json");
      const w = await world({ servers: { vllm: server(VLLM) }, affinity: createAffinity({ file }) });
      try {
        const text = body({ mark: hourMark });
        await send(w, { text });
        await w.deps.affinity.save();

        const reborn = createAffinity({ file });
        assert.equal(await reborn.load(NOW + 30 * MINUTE), 1);
        assert.equal(reborn.get(key(text), NOW + 30 * MINUTE), "vllm");

        // And it drives selection: a router that restarted keeps the conversation on its endpoint.
        const second = await world({
          servers: { vllm: server(VLLM), spark: server(SPARK) },
          affinity: reborn,
          rules: [{ when: `${VLLM}/v1/models`, reply: () => new Response("", { status: 500 }) }],
        });
        try {
          await send(second, { text: body({ mark: hourMark, turns: 2 }) });
          assert.equal(
            messagesTo(second, SPARK).length,
            1,
            "vllm is down now, so it moves; the binding is a preference",
          );
        } finally {
          await second.home.cleanup();
        }
      } finally {
        await w.home.cleanup();
      }
    } finally {
      await dir.cleanup();
    }
  });

  it("is what cacheTtlOf says about the request", () => {
    const ttlOf = (mark) => cacheTtlOf(JSON.parse(body({ mark })));
    assert.equal(ttlOf(hourMark), 3_600_000);
    assert.equal(ttlOf(cacheMark), 300_000);
  });
});

describe("sticky mode: a session moves off its own account when that account cannot take the work", () => {
  const quota = { [QUOTA_HEADERS.status]: "rejected", [QUOTA_HEADERS.fiveHour]: "100", "retry-after": "1800" };
  const as = (profile) => ({
    authorization: CLIENT_AUTH,
    "x-zclaude-token": "router-secret",
    "x-zclaude-profile": profile,
  });
  const row = (w) => ({ kind: w.recorded[0].kind, session: w.recorded[0].session, account: w.recorded[0].account });

  it("sends a session whose own account is at 96% to the roomiest account, with that account's login", async () => {
    const w = await world({ anthropic: [account("full", 96), account("roomy", 8)] });
    try {
      const out = await send(w, { text: body({ model: "claude-opus-5" }), headers: as("full") });
      assert.equal(out.status(), 200);
      const [call] = messagesTo(w, ANTHROPIC);
      assert.equal(call.authorization, "Bearer oat-roomy", "not the session's own, which is nearly spent");
      assert.equal(out.headers()["x-zclaude-target"], "session/roomy");
      assert.deepEqual(row(w), { kind: "anthropic", session: "full", account: "roomy" });
      // The same table, a session on the account with room: its own login, untouched.
      const own = await world({ anthropic: [account("full", 96), account("roomy", 8)] });
      try {
        const kept = await send(own, { text: body({ model: "claude-opus-5" }), headers: as("roomy") });
        assert.equal(kept.headers()["x-zclaude-target"], "session/own login");
        assert.equal(messagesTo(own, ANTHROPIC)[0].authorization, CLIENT_AUTH);
        assert.deepEqual(row(own), { kind: "session", session: "roomy", account: "roomy" });
      } finally {
        await own.home.cleanup();
      }
    } finally {
      await w.home.cleanup();
    }
  });

  it("serves the same request from another account on a quota 429 from the session's own login, and sits that account out", async () => {
    const resetAt = Math.floor(NOW / 1000) + 1800;
    const w = await world({
      anthropic: [account("full", 10), account("roomy", 60)],
      rules: [
        {
          when: ANTHROPIC,
          times: 1,
          reply: () =>
            new Response("spent", { status: 429, headers: { ...quota, [QUOTA_HEADERS.reset]: String(resetAt) } }),
        },
      ],
    });
    try {
      const out = await send(w, { text: body({ model: "claude-opus-5", system: "cwd: /one" }), headers: as("full") });
      assert.equal(out.status(), 200, "the client never sees the 429");
      assert.deepEqual(
        messagesTo(w, ANTHROPIC).map((call) => call.authorization),
        [CLIENT_AUTH, "Bearer oat-roomy"],
        "its own login first, then the roomiest account's",
      );
      assert.equal(w.recorded[0].attempts, 2);
      assert.deepEqual(row(w), { kind: "anthropic", session: "full", account: "roomy" });
      assert.deepEqual(
        w.selector.sittingOut(w.clock.now).map((one) => one.name),
        ["full"],
        "the account sits out, not the session target every session shares",
      );

      // Its next request goes straight to the other account.
      await send(w, { text: body({ model: "claude-opus-5", system: "cwd: /two" }), headers: as("full") });
      assert.equal(messagesTo(w, ANTHROPIC).at(-1).authorization, "Bearer oat-roomy");

      // A session started on another account keeps its own login throughout.
      const other = await send(w, {
        text: body({ model: "claude-opus-5", system: "cwd: /three" }),
        headers: as("roomy"),
      });
      assert.equal(other.status(), 200);
      assert.equal(other.headers()["x-zclaude-target"], "session/own login");
      assert.equal(messagesTo(w, ANTHROPIC).at(-1).authorization, CLIENT_AUTH);
      assert.deepEqual(row({ recorded: [w.recorded.at(-1)] }), { kind: "session", session: "roomy", account: "roomy" });
    } finally {
      await w.home.cleanup();
    }
  });

  it("moves a session on the request after the one whose quota headers crossed the ceiling, not 30 s later", async () => {
    const w = await world({
      anthropic: [account("full", 90), account("roomy", 8)],
      rules: [
        {
          when: ANTHROPIC,
          times: 1,
          reply: () =>
            streamingResponse(sseBody({ model: "claude-from-anthropic" }), {
              headers: { [QUOTA_HEADERS.fiveHour]: "0.96", [QUOTA_HEADERS.status]: "allowed_warning" },
            }),
        },
      ],
    });
    // The profile a session names resolves to its record, as service.js does.
    w.deps.recordForProfile = async (name) => ({ name, provider: "anthropic" });
    try {
      await send(w, { text: body({ model: "claude-opus-5", system: "cwd: /one" }), headers: as("full") });
      assert.equal(messagesTo(w, ANTHROPIC)[0].authorization, CLIENT_AUTH, "at 90% it is still its own login");
      // No refresh of the snapshot between the two: the reading on the first
      // response is all the router has to go on.
      await send(w, { text: body({ model: "claude-opus-5", system: "cwd: /two" }), headers: as("full") });
      assert.equal(messagesTo(w, ANTHROPIC).at(-1).authorization, "Bearer oat-roomy");
      assert.deepEqual(row({ recorded: [w.recorded.at(-1)] }), {
        kind: "anthropic",
        session: "full",
        account: "roomy",
      });
    } finally {
      await w.home.cleanup();
    }
  });

  it("paces a burst 429 on the session's own login on that same login", async () => {
    const w = await world({
      anthropic: [account("full", 10), account("roomy", 60)],
      rules: [
        {
          when: ANTHROPIC,
          times: 1,
          reply: () => new Response("busy", { status: 429, headers: { "retry-after": "1" } }),
        },
      ],
    });
    try {
      const out = await send(w, { text: body({ model: "claude-opus-5" }), headers: as("full") });
      assert.equal(out.status(), 200);
      assert.deepEqual(
        messagesTo(w, ANTHROPIC).map((call) => call.authorization),
        [CLIENT_AUTH, CLIENT_AUTH],
      );
      assert.deepEqual(w.selector.sittingOut(w.clock.now), [], "a pause is not a spent window");
      assert.deepEqual(row(w), { kind: "session", session: "full", account: "full" });
    } finally {
      await w.home.cleanup();
    }
  });

  it("hands a quota 429 back to a session that names no profile, since there is no account to move it off", async () => {
    const w = await world({
      anthropic: [account("roomy", 5)],
      rules: [{ when: ANTHROPIC, reply: () => new Response("spent", { status: 429, headers: quota }) }],
    });
    try {
      const out = await send(w, { text: body({ model: "claude-opus-5" }) });
      assert.equal(out.status(), 429);
      assert.equal(messagesTo(w, ANTHROPIC).length, 1);
      assert.deepEqual(w.selector.sittingOut(w.clock.now), []);
    } finally {
      await w.home.cleanup();
    }
  });

  it("never moves a session for a 401: a login that is refused is that session's to fix", async () => {
    const w = await world({
      anthropic: [account("full", 10), account("roomy", 60)],
      rules: [{ when: ANTHROPIC, times: 1, reply: () => new Response("no", { status: 401 }) }],
    });
    try {
      const out = await send(w, { text: body({ model: "claude-opus-5" }), headers: as("full") });
      assert.equal(out.status(), 401);
      assert.equal(messagesTo(w, ANTHROPIC).length, 1, "no other account's login is spent on it");
      assert.deepEqual(w.selector.sittingOut(w.clock.now), []);
    } finally {
      await w.home.cleanup();
    }
  });
});

describe("what a ledger row says about who answered", () => {
  const withProfile = (profile) => ({
    authorization: CLIENT_AUTH,
    "x-zclaude-token": "t",
    "x-zclaude-profile": profile,
  });
  const pick = (entry) => ({ kind: entry.kind, session: entry.session, account: entry.account, via: entry.via });

  it("names the target's kind, the session's starting profile and the account that served, or null", async () => {
    const w = await world({
      servers: { vllm: server(VLLM) },
      zai: ["glm-account"],
      anthropic: [account("roomy", 5)],
      routes: { haiku: { to: ["glm", "session"] } },
      targets: { glm: { kind: "zai", model: "latest" } },
    });
    try {
      await send(w, { text: body({ model: "claude-opus-5", system: "cwd: /none" }) });
      assert.deepEqual(pick(w.recorded[0]), { kind: "session", session: null, account: null, via: "own login" });

      // A profile this machine has no numbers for: its own login, recorded as its own account.
      await send(w, { text: body({ model: "claude-opus-5", system: "cwd: /work" }), headers: withProfile("work") });
      assert.deepEqual(pick(w.recorded.at(-1)), {
        kind: "session",
        session: "work",
        account: "work",
        via: "own login",
      });

      await send(w, { text: body({ system: "cwd: /sonnet" }), headers: withProfile("work") });
      assert.deepEqual(pick(w.recorded.at(-1)), { kind: "endpoint", session: "work", account: null, via: "vllm" });

      await send(w, { text: body({ model: "claude-haiku-4-5", system: "cwd: /haiku" }), headers: withProfile("work") });
      // A table target naming no Z.ai profile is recorded under the provider.
      assert.deepEqual(pick(w.recorded.at(-1)), { kind: "zai", session: "work", account: null, via: "zai" });
    } finally {
      await w.home.cleanup();
    }
  });

  it("names the account whose login served a rotated or balanced request", async () => {
    const w = await world({
      mode: "balanced",
      anthropic: [account("full", 92), account("roomy", 8)],
    });
    try {
      await send(w, { text: body({ model: "claude-opus-5", system: "cwd: /balanced" }), headers: withProfile("full") });
      assert.deepEqual(pick(w.recorded[0]), { kind: "anthropic", session: "full", account: "roomy", via: "roomy" });
    } finally {
      await w.home.cleanup();
    }
  });
});

describe("auto mode's permission check is never handed to an alternate", () => {
  const MONITOR = "You are a security monitor for autonomous coding agents. Decide whether the action may run.";
  const small = (system) =>
    JSON.stringify({
      model: "claude-sonnet-5",
      stream: false,
      max_tokens: 64,
      system,
      messages: [{ role: "user", content: "Bash: ls" }],
    });

  it("goes to the session on its own login even with a healthy server and GLM, while an ordinary one goes to the server", async () => {
    const w = await world({ servers: { vllm: server(VLLM, { tools: true }) }, zai: ["glm-account"] });
    try {
      await send(w, { text: small(MONITOR) });
      assert.equal(callsTo(w, VLLM).length, 0);
      assert.equal(messagesTo(w, ZAI).length, 0);
      const [call] = messagesTo(w, ANTHROPIC);
      assert.equal(call.authorization, CLIENT_AUTH);
      assert.equal(call.json.model, "claude-sonnet-5");

      await send(w, { text: small("You are a helpful summariser.") });
      assert.equal(messagesTo(w, VLLM).length, 1, "the same shape with an ordinary prompt is alternate work");
    } finally {
      await w.home.cleanup();
    }
  });

  it("sends a checked turn where the table says, without the check, and the command check to Claude", async () => {
    const w = await world({ servers: { vllm: server(VLLM, { tools: true }) }, zai: ["glm-account"] });
    const turn = { ...JSON.parse(small("You are a helpful summariser.")), safeguards: { mode: "x" } };
    try {
      await send(w, { text: JSON.stringify(turn) });
      const [helper] = messagesTo(w, VLLM);
      assert.ok(helper, "the turn went to the helper the table names");
      assert.equal(Object.hasOwn(helper.json, "safeguards"), false, "the helper never sees the field");
      assert.equal(w.recorded.at(-1).unchecked, true);

      await send(w, { text: small(MONITOR) });
      assert.equal(messagesTo(w, ANTHROPIC).length, 1, "Claude Code's own command check goes to Claude");
      assert.equal(w.recorded.at(-1).commandCheck, true);
      assert.equal(Object.hasOwn(w.recorded.at(-1), "unchecked"), false);
    } finally {
      await w.home.cleanup();
    }
  });

  it("knows a command check by Claude Code's fallback_check marker too, and sends it to Claude", async () => {
    const w = await world({ servers: { vllm: server(VLLM, { tools: true }) }, zai: ["glm-account"] });
    const marked = {
      ...JSON.parse(small("Decide whether this action may run.")),
      metadata: { user_id: JSON.stringify({ device_id: "d", session_id: "s", fallback_check: 1 }) },
    };
    try {
      await send(w, { text: JSON.stringify(marked) });
      assert.equal(callsTo(w, VLLM).length, 0, "never the helper");
      assert.equal(messagesTo(w, ANTHROPIC).length, 1);
      assert.equal(w.recorded.at(-1).commandCheck, true);
    } finally {
      await w.home.cleanup();
    }
  });

  it("keeps the check on a turn that goes to Claude, untouched", async () => {
    const w = await world({});
    const turn = {
      ...JSON.parse(small("You are a helpful summariser.")),
      model: "claude-opus-5",
      safeguards: { mode: "x" },
    };
    try {
      await send(w, { text: JSON.stringify(turn) });
      const [call] = messagesTo(w, ANTHROPIC);
      assert.deepEqual(call.json.safeguards, { mode: "x" });
      assert.equal(Object.hasOwn(w.recorded.at(-1), "unchecked"), false);
    } finally {
      await w.home.cleanup();
    }
  });

  it("goes to an Anthropic account in balanced mode, never an alternate", async () => {
    const accounts = [
      {
        name: "roomy",
        provider: "anthropic",
        registered: true,
        accountUuid: "u",
        organizationUuid: "o",
        weight: 5,
        tier: "default_claude_max_5x",
        refreshExpired: false,
        quarantined: false,
        state: "ok",
        sessions: 0,
        windows: { fiveHour: { pct: 5, resetsAt: null }, weekly: { pct: 5, resetsAt: null }, scoped: [] },
      },
    ];
    const w = await world({ mode: "balanced", anthropic: accounts, servers: { vllm: server(VLLM) } });
    try {
      await send(w, { text: small(MONITOR) });
      assert.equal(callsTo(w, VLLM).length, 0);
      assert.equal(messagesTo(w, ANTHROPIC)[0].authorization, "Bearer oat-roomy");
    } finally {
      await w.home.cleanup();
    }
  });
});
