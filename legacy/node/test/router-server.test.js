// The listener, the conversation key and the ledger, plus real sockets.
//
// Almost everything about the router is tested without a socket, because
// sockets are slow and flaky. The tests here use real ones anyway: chunked
// encoding, header casing, backpressure and abort-on-disconnect only behave
// like themselves over a real connection, and so does the one question the
// listener exists for, who is admitted and what happens to everybody else.
// Every upstream is a fake on 127.0.0.1; nothing leaves the machine.

import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { createServer, request } from "node:http";
import { join } from "node:path";
import { describe, it } from "node:test";

import { classifyRequest, systemText } from "../src/router/classify.js";
import { conversationKey, createAffinity, DEFAULT_TTL_MS } from "../src/router/affinity.js";
import { createLedger, DEFAULT_CAP } from "../src/router/ledger.js";
import { DEFAULT_ROUTER_CONFIG, ROUTE_CLASSES } from "../src/router/config.js";
import { createSelector } from "../src/router/select.js";
import { hostAllowed, passthroughOnly, routerTokenFrom, startRouter } from "../src/router/server.js";
import { mintToken } from "../src/router/state.js";
import { ROUTER_TOKEN_HEADER, tokenMatches } from "../src/router/inject.js";
import { putRegistered } from "../src/profiles/registry.js";
import { tempHome } from "./helpers.js";
import { sseBody } from "./router-fixtures.js";

const NOW = 1_800_000_000_000;

describe("the local caller check", () => {
  it("accepts only a loopback Host on our port", () => {
    // A page on evil.com whose DNS answers 127.0.0.1 still arrives with
    // `Host: evil.com`, which is what this catches.
    assert.equal(hostAllowed("127.0.0.1:34317", 34_317), true);
    assert.equal(hostAllowed("localhost:34317", 34_317), true);
    assert.equal(hostAllowed("127.0.0.1", 34_317), true, "a default port is still us");
    assert.equal(hostAllowed("evil.com", 34_317), false);
    assert.equal(hostAllowed("evil.com:34317", 34_317), false);
    assert.equal(hostAllowed("127.0.0.1:9999", 34_317), false, "another port is another service");
    assert.equal(hostAllowed(undefined, 34_317), false);
  });

  it("compares tokens in constant time, and never as a length oracle", () => {
    const token = mintToken();
    assert.match(token, /^zcr_/u);
    assert.equal(tokenMatches(token, token), true);
    assert.equal(tokenMatches(`${token}x`, token), false, "a longer guess is refused without comparing");
    assert.equal(tokenMatches("", token), false);
    assert.equal(tokenMatches(null, token), false);
    assert.equal(tokenMatches(token, null), false);
  });

  it("reads the router token from its own header, never from the session's authorization", () => {
    // `authorization` belongs to the session: it is its own login, passed to
    // Anthropic untouched, so it can never double as the router's credential.
    assert.equal(ROUTER_TOKEN_HEADER, "x-zclaude-token");
    assert.equal(routerTokenFrom({ "x-zclaude-token": "  abc " }), "abc");
    assert.equal(routerTokenFrom({ authorization: "Bearer abc" }), "");
    assert.equal(routerTokenFrom({ "x-api-key": "abc" }), "");
    assert.equal(routerTokenFrom({}), "");
  });
});

describe("the conversation key", () => {
  const request = (over = {}) =>
    classifyRequest({
      model: "claude-opus-5",
      system: [{ type: "text", text: "You are Claude Code. cwd: /work/repo" }],
      tools: [{ name: "Bash" }, { name: "Read" }],
      messages: [{ role: "user", content: "fix the bug" }],
      ...over,
    });

  it("is the same for the same conversation and different for another", () => {
    assert.equal(conversationKey(request()), conversationKey(request()));
    const elsewhere = request({ system: [{ type: "text", text: "You are Claude Code. cwd: /other/repo" }] });
    assert.notEqual(conversationKey(request()), conversationKey(elsewhere), "a different project is a different key");
    const later = request({ messages: [{ role: "user", content: "something else entirely" }] });
    assert.notEqual(conversationKey(request()), conversationKey(later));
  });

  it("changes when a compaction rewrites the first turn", () => {
    // The property that makes this the right key rather than a heuristic: the
    // binding is released at exactly the moment the cache it protects stops
    // existing, with no TTL tuning and no special case.
    const compacted = request({ messages: [{ role: "user", content: "[summary of earlier conversation]" }] });
    assert.notEqual(conversationKey(request()), conversationKey(compacted));
  });

  it("survives a change that does not invalidate the cache", () => {
    const longer = request({
      messages: [
        { role: "user", content: "fix the bug" },
        { role: "assistant", content: "on it" },
        { role: "user", content: "and the tests" },
      ],
    });
    assert.equal(conversationKey(request()), conversationKey(longer), "a later turn is the same conversation");
  });

  it("reads the system prompt in either shape, capped", () => {
    assert.equal(systemText("plain"), "plain");
    assert.equal(systemText([{ text: "a" }, { text: "b" }]), "a\nb");
    assert.equal(systemText(null), "");
    assert.equal(systemText("x".repeat(20_000)).length, 8192);
  });
});

describe("holding a conversation to an account", () => {
  const request = { systemText: "s", toolNames: ["Bash"], firstUserText: "hello" };

  it("remembers and forgets on the clock Anthropic's cache uses", () => {
    const affinity = createAffinity({ ttlMs: DEFAULT_TTL_MS });
    affinity.bind(request, "work", NOW);
    assert.equal(affinity.get(request, NOW + 1000), "work");
    assert.equal(
      affinity.get(request, NOW + DEFAULT_TTL_MS + 1),
      null,
      "past the cache lifetime there is nothing to stay near",
    );
  });

  it("forgets on release, which a quota 429 does", () => {
    const affinity = createAffinity();
    affinity.bind(request, "work", NOW);
    affinity.release(request);
    assert.equal(affinity.get(request, NOW), null);
  });

  it("evicts the least recently used rather than growing for abandoned tabs", () => {
    const affinity = createAffinity({ max: 2 });
    affinity.bind({ ...request, firstUserText: "one" }, "a", NOW);
    affinity.bind({ ...request, firstUserText: "two" }, "b", NOW);
    affinity.get({ ...request, firstUserText: "one" }, NOW);
    affinity.bind({ ...request, firstUserText: "three" }, "c", NOW);
    assert.equal(affinity.size(), 2);
    assert.equal(affinity.get({ ...request, firstUserText: "one" }, NOW), "a", "recently used survives");
    assert.equal(affinity.get({ ...request, firstUserText: "two" }, NOW), null, "the oldest went");
  });

  it("does nothing at all when it is switched off", () => {
    const affinity = createAffinity({ enabled: false });
    affinity.bind(request, "work", NOW);
    assert.equal(affinity.get(request, NOW), null);
    assert.equal(affinity.size(), 0);
  });
});

describe("the request ledger", () => {
  it("keeps metadata and never a body", () => {
    const ledger = createLedger();
    ledger.record({
      at: NOW,
      klass: "opus",
      target: "work",
      model: "m",
      status: 200,
      ms: 1200,
      usage: { input: 5, output: 7 },
    });
    const [entry] = ledger.recent();
    assert.equal(entry.target, "work");
    assert.equal(entry.usage.output, 7);
    assert.equal(JSON.stringify(entry).includes("prompt"), false, "prompts are the most sensitive thing here");
  });

  it("caps itself and reports the newest first", () => {
    const ledger = createLedger({ cap: 3 });
    for (let index = 0; index < 10; index += 1) ledger.record({ at: NOW + index, klass: "opus", status: 200 });
    assert.equal(ledger.size(), 3);
    assert.equal(ledger.recent()[0].at, NOW + 9);
  });

  it("summarises without walking the caller through the list", () => {
    const ledger = createLedger();
    ledger.record({ klass: "opus", target: "work", status: 200, usage: { input: 10, output: 5 } });
    ledger.record({ klass: "sonnet", target: "glm", status: 200, usage: { input: 1, output: 1 } });
    ledger.record({ klass: "opus", target: "work", status: 429 });
    const summary = ledger.summary();
    assert.equal(summary.requests, 3);
    assert.equal(summary.byTarget.work, 2);
    assert.equal(summary.byClass.sonnet, 1);
    assert.equal(summary.tokens, 17);
  });

  it("keeps who answered: the target's kind, the session's starting profile and the account that served", () => {
    const ledger = createLedger();
    const pick = (entry) => [entry.kind, entry.session, entry.account];
    ledger.record({
      at: NOW,
      kind: "anthropic",
      session: "full",
      account: "roomy",
      klass: "opus",
      target: "session",
      via: "roomy",
      status: 200,
    });
    ledger.record({ at: NOW + 1, kind: "endpoint", session: "work", account: null, klass: "haiku", status: 200 });
    ledger.record({ at: NOW + 2, klass: "opus", target: "session", status: 200 });
    assert.deepEqual(ledger.recent().map(pick), [
      [null, null, null],
      ["endpoint", "work", null],
      ["anthropic", "full", "roomy"],
    ]);
  });

  it("never lets a listener break the request it was recording", () => {
    const ledger = createLedger();
    ledger.subscribe(() => {
      throw new Error("a page went away mid-write");
    });
    ledger.record({ klass: "opus", status: 200 });
    assert.equal(ledger.size(), 1);
  });

  it("has a cap that is a rolling view rather than a database", () => {
    assert.equal(DEFAULT_CAP, 500);
  });
});

describe("the table a session without the token gets", () => {
  it("sends every class to the session's own login in sticky mode, and nothing else", () => {
    const balanced = {
      ...DEFAULT_ROUTER_CONFIG,
      anthropic: "balanced",
      targets: { any: { kind: "anthropic", profile: "auto" }, glm: { kind: "zai", model: "latest" } },
      routes: Object.fromEntries(ROUTE_CLASSES.map((klass) => [klass, { to: ["glm", "any"] }])),
    };
    const passed = passthroughOnly(balanced);
    assert.equal(passed.anthropic, "sticky");
    assert.deepEqual(passed.targets, { session: { kind: "session" } });
    for (const klass of ROUTE_CLASSES) assert.deepEqual(passed.routes[klass], { to: ["session"] });
    assert.deepEqual(Object.keys(passed.routes), [...ROUTE_CLASSES], "no route survives from the table");
    // Everything that is not a route is kept: the limits and the hold still apply.
    assert.equal(passed.limits, balanced.limits);
    assert.equal(passed.hold, balanced.hold);
    assert.equal(passed.port, balanced.port);
    // And the table itself is not touched: the next admitted session gets it.
    assert.equal(balanced.anthropic, "balanced");
    assert.deepEqual(balanced.routes.opus, { to: ["glm", "any"] });
    assert.ok(Object.hasOwn(balanced.targets, "any"));
  });
});

describe("over a real socket", () => {
  /** A real upstream on a real port, so chunking and abort behave like themselves. */
  function startUpstream() {
    const seen = [];
    const server = createServer((req, res) => {
      const chunks = [];
      req.on("data", (chunk) => {
        chunks.push(chunk);
      });
      req.on("end", () => {
        seen.push({ url: req.url, headers: req.headers, body: Buffer.concat(chunks).toString("utf8") });
        res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
        // Written in pieces, so the client genuinely sees a stream.
        const parts = sseBody({ model: "upstream-model" }).match(/[\S\s]{1,40}/gu) ?? [];
        let at = 0;
        const timer = setInterval(() => {
          if (at >= parts.length) {
            clearInterval(timer);
            res.end();
            return;
          }
          res.write(parts[at]);
          at += 1;
        }, 1);
        // On `res`, not `req`: a request's `close` fires as soon as its body
        // has been received, which would clear the timer before a single event
        // was written.
        res.on("close", () => clearInterval(timer));
      });
    });
    return new Promise((resolve) => {
      server.listen(0, "127.0.0.1", () => resolve({ server, seen, base: `http://127.0.0.1:${server.address().port}` }));
    });
  }

  /** A local model server on a real port: the model list, and a generation naming its own model. */
  function startModelServer() {
    const seen = [];
    const server = createServer((req, res) => {
      seen.push({ url: req.url, headers: req.headers });
      if (req.url === "/v1/models") {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ data: [{ id: "qwen-local", max_model_len: 32_768 }] }));
        return;
      }
      res.writeHead(200, { "content-type": "text/event-stream" });
      res.end(sseBody({ model: "qwen-local" }));
    });
    return new Promise((resolve) => {
      server.listen(0, "127.0.0.1", () =>
        resolve({
          server,
          seen,
          base: `http://127.0.0.1:${server.address().port}`,
          close: () =>
            new Promise((resolve) => {
              server.closeAllConnections?.();
              server.close(resolve);
            }),
        }),
      );
    });
  }

  const message = (model) =>
    JSON.stringify({ model, stream: true, max_tokens: 64, messages: [{ role: "user", content: "hi" }] });
  const OWN_LOGIN = "Bearer sk-ant-oat-the-callers-own-login";

  it("streams a request through end to end, and counts it as served", async () => {
    const upstream = await startUpstream();
    const ledger = createLedger();
    const target = { name: "work", kind: "anthropic", profile: "work", record: { name: "work", dir: "/tmp/work" } };
    const router = await startRouter({
      env: {},
      port: 0,
      deps: {
        config: {
          ...DEFAULT_ROUTER_CONFIG,
          targets: { work: { kind: "anthropic", profile: "work" } },
          routes: { ...DEFAULT_ROUTER_CONFIG.routes, opus: { to: ["work"] } },
          hold: { enabled: false, ceilingMs: 0, pollMs: 1000 },
        },
        selector: {
          choose: async () => ({ target, reason: null, rest: [] }),
          penalise: () => {},
          sittingOut: () => [],
        },
        tokens: {
          tokenFor: async () => ({ state: "ok", value: "upstream-token" }),
          invalidate: () => {},
          size: () => 0,
        },
        catalogue: { list: async () => ({ models: [] }), resolve: () => ({ id: null }) },
        ledger,
        bases: { anthropicBase: upstream.base, zaiBase: upstream.base },
      },
    });

    try {
      const response = await fetch(`${router.url}/v1/messages`, {
        method: "POST",
        headers: { "x-zclaude-token": router.token, "content-type": "application/json" },
        body: JSON.stringify({ model: "claude-opus-5", stream: true, messages: [{ role: "user", content: "hi" }] }),
      });

      assert.equal(response.status, 200);
      assert.equal(response.headers.get("x-zclaude-target"), "work");
      assert.equal(response.headers.get("content-encoding"), null, "never a lie about encoding");

      // Read it as a stream, which is the point of the whole exercise.
      const pieces = [];
      for await (const chunk of response.body) pieces.push(Buffer.from(chunk));
      const text = Buffer.concat(pieces).toString("utf8");
      assert.match(text, /message_start/u);
      assert.match(text, /message_stop/u);
      assert.ok(pieces.length > 1, "it arrived in pieces rather than all at once");

      assert.equal(upstream.seen[0].headers.authorization, "Bearer upstream-token", "signed as the account");
      assert.equal(upstream.seen[0].headers["accept-encoding"], "identity");
      assert.equal(upstream.seen[0].headers["x-api-key"], undefined, "which would bill the API instead of the plan");

      const [entry] = ledger.recent();
      assert.equal(entry.model, "upstream-model", "the model the upstream said, never the one we asked for");
      assert.equal(entry.usage.output, 20);

      const health = await fetch(`${router.url}/__zclaude/healthz`).then((one) => one.json());
      assert.equal(health.ok, true);
      assert.equal(health.served, 1, "healthz itself is not counted as served traffic");
    } finally {
      await router.close();
      upstream.server.close();
    }
  });

  it("passes a session with no token, or the wrong one, to its own login in balanced mode: no account's login, no alternate, no 401", async () => {
    // Found live: a router that minted a new token on each start answered every
    // session already running with a 401, which Claude Code reads as a lost
    // sign-in. Routing is what the token buys; without it a session is proxied
    // to Anthropic exactly as though the router were not there.
    const home = await tempHome();
    const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude"), USER: "tester" };
    const anthropic = await startUpstream();
    const local = await startModelServer();
    try {
      await mkdir(join(home.dir, "roomy"), { recursive: true });
      await putRegistered({ name: "roomy", provider: "anthropic", dir: join(home.dir, "roomy") }, env);
      await putRegistered(
        {
          name: "ml",
          provider: "vllm",
          url: local.base,
          model: { id: "qwen-local", contextWindow: 32_768, tools: false },
          equivalent: "sonnet",
        },
        env,
      );
      const selector = createSelector({
        env,
        intervalMs: 0,
        inventoryImpl: async () => ({
          accounts: [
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
          ],
        }),
      });
      await selector.refresh({ now: Date.now(), force: true });
      const injected = [];
      const router = await startRouter({
        env,
        port: 0,
        deps: {
          config: {
            ...DEFAULT_ROUTER_CONFIG,
            anthropic: "balanced",
            hold: { enabled: false, ceilingMs: 0, pollMs: 500 },
          },
          selector,
          // The roomiest account's login is there to be injected, and a server is there to be tried.
          tokens: {
            tokenFor: async (one) => {
              const value = one.kind === "anthropic" ? "oat-roomy" : one.kind === "zai" ? "zai-key" : null;
              if (value) injected.push(one.name);
              return { state: "ok", value, detail: null };
            },
            invalidate: () => {},
            size: () => 0,
          },
          catalogue: { list: async () => ({ models: [] }), resolve: () => ({ id: null }) },
          ledger: createLedger(),
          bases: { anthropicBase: anthropic.base, zaiBase: anthropic.base },
        },
      });
      try {
        const post = (headers, model = "claude-sonnet-5") =>
          fetch(`${router.url}/v1/messages`, {
            method: "POST",
            headers: { "content-type": "application/json", authorization: OWN_LOGIN, ...headers },
            body: message(model),
          });
        const answered = async (response) => {
          const text = await response.text();
          return { status: response.status, target: response.headers.get("x-zclaude-target"), text };
        };

        // With the token, the table applies: sonnet work goes to the server, opus to the roomiest account.
        const sonnet = await answered(await post({ "x-zclaude-token": router.token }));
        assert.equal(sonnet.status, 200);
        assert.match(sonnet.target, /^ml$/u);
        assert.match(sonnet.text, /qwen-local/u);
        const opus = await answered(await post({ "x-zclaude-token": router.token }, "claude-opus-5"));
        assert.equal(opus.target, "session/roomy", "the session slot, answered by the roomiest account");
        assert.equal(anthropic.seen.at(-1).headers.authorization, "Bearer oat-roomy", "balanced mode injects a login");
        assert.equal(local.seen.filter((one) => one.url === "/v1/messages").length, 1);

        // Without the token, and with a wrong one: the session's own login, exactly as sent.
        for (const headers of [{}, { "x-zclaude-token": "zcr_not-this-routers-token" }, { "x-zclaude-token": "" }]) {
          const before = { anthropic: anthropic.seen.length, local: local.seen.length, injected: injected.length };
          const out = await answered(await post(headers));
          assert.equal(out.status, 200, JSON.stringify(headers));
          assert.equal(out.target, "session/own login", "routed as the session's own login");
          assert.match(out.text, /upstream-model/u, "Anthropic's answer, not a refusal of ours");
          const sent = anthropic.seen.at(-1);
          assert.equal(sent.headers.authorization, OWN_LOGIN, "the caller's own Authorization, byte for byte");
          assert.equal(sent.headers["x-zclaude-token"], undefined, "our token never leaves the machine");
          assert.equal(anthropic.seen.length, before.anthropic + 1);
          assert.equal(local.seen.length, before.local, "no alternate was tried or probed for it");
          assert.equal(injected.length, before.injected, "and no account's login was read for it");
        }
        // A sonnet request too, which the table would have sent to the server.
        const out = await answered(await post({}, "claude-sonnet-5"));
        assert.equal(out.target, "session/own login");
        assert.equal(anthropic.seen.at(-1).headers.authorization, OWN_LOGIN);
        assert.match(anthropic.seen.at(-1).body, /"claude-sonnet-5"/u, "and its model is not rewritten");

        // The router token presented as the session's own credential is not admission either.
        const bearerOnly = await answered(await post({ authorization: `Bearer ${router.token}` }));
        assert.equal(bearerOnly.status, 200);
        assert.equal(bearerOnly.target, "session/own login");
        assert.equal(
          anthropic.seen.at(-1).headers.authorization,
          `Bearer ${router.token}`,
          "passed through as what it is",
        );

        const health = await fetch(`${router.url}/__zclaude/healthz`).then((one) => one.json());
        assert.equal(health.served, 7, "every one of them was served, and counted");
      } finally {
        await router.close();
      }
    } finally {
      await local.close();
      anthropic.server.closeAllConnections?.();
      anthropic.server.close();
      await home.cleanup();
    }
  });

  it("refuses a request that does not name us as its host", async () => {
    // `fetch` will not send a Host it did not choose, so this goes through the
    // raw client. The check it exercises is the DNS-rebinding one: a page on
    // evil.com whose DNS answers 127.0.0.1 reaches the socket but arrives with
    // its own name in the header.
    const router = await startRouter({
      env: {},
      port: 0,
      deps: {
        config: { ...DEFAULT_ROUTER_CONFIG, hold: { enabled: false, ceilingMs: 0, pollMs: 1000 } },
        selector: { choose: async () => ({ target: null, rest: [] }), penalise: () => {}, sittingOut: () => [] },
        tokens: { tokenFor: async () => ({ state: "ok", value: "t" }), invalidate: () => {}, size: () => 0 },
        catalogue: { list: async () => ({ models: [] }), resolve: () => ({ id: null }) },
        ledger: createLedger(),
        bases: { anthropicBase: "http://127.0.0.1:1", zaiBase: "http://127.0.0.1:1" },
      },
    });
    try {
      const status = await new Promise((resolve, reject) => {
        const client = request(
          {
            host: "127.0.0.1",
            port: router.port,
            method: "POST",
            path: "/v1/messages",
            headers: { host: "evil.com", "x-zclaude-token": router.token, "content-length": "2" },
          },
          (response) => {
            response.resume();
            resolve(response.statusCode);
          },
        );
        client.on("error", reject);
        client.end("{}");
      });
      assert.equal(status, 403);
    } finally {
      await router.close();
    }
  });
});
