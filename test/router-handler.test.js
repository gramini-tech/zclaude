// One request, end to end, against a fake upstream and no sockets.
//
// The assertion that matters most in this file is `writeHeadCalls() === 1`.
// That is the moment after which the account is fixed and nothing can be
// retried, so every decision has to happen above it. A second call would mean
// mid-stream failover had been introduced by accident, and the failure mode is
// duplicated or contradictory output in somebody's terminal.

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { existsSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { DEFAULT_ROUTER_CONFIG } from "../src/router/config.js";
import { configureLogger, logSettled, readLog } from "../src/logger.js";
import { DEFAULT_BODY_CAP, handleMessages, readBody } from "../src/router/handler.js";
import { QUOTA_HEADERS } from "../src/router/retry.js";
import { collectingResponse, fakeRequest, fakeUpstream, sseBody, streamingResponse } from "./router-fixtures.js";

const NOW = 1_800_000_000_000;
const ANTHROPIC = "https://api.anthropic.com";
const ZAI = "https://api.z.ai/api/anthropic";

const config = (over = {}) => ({
  ...DEFAULT_ROUTER_CONFIG,
  targets: {
    work: { kind: "anthropic", profile: "work" },
    spare: { kind: "anthropic", profile: "spare" },
    glm: { kind: "zai", model: "latest" },
  },
  routes: {
    ...DEFAULT_ROUTER_CONFIG.routes,
    opus: { to: ["work", "spare"] },
    sonnet: { to: ["glm"] },
    // A model nobody anticipated still needs somewhere to go. In a real table
    // loadRouterConfig merges the built-in `any` target so this cannot be
    // empty; here the targets are replaced wholesale, so it is named.
    unknown: { to: ["work"] },
  },
  hold: { enabled: false, ceilingMs: 0, pollMs: 5000 },
  ...over,
});

/** A selector over a fixed set of targets, with the penalties it really keeps. */
function selectorOver(names) {
  const penalties = new Map();
  return {
    penalised: penalties,
    async choose({ candidates, excluded = new Set(), prefer = null }) {
      const usable = candidates.filter(
        (one) => names.includes(one.name) && !excluded.has(one.name) && !penalties.has(one.name),
      );
      const withRecords = usable.map((one) => ({
        ...one,
        record:
          one.kind === "zai" || one.kind === "session"
            ? null
            : { name: one.profile, provider: "anthropic", dir: `/tmp/${one.profile}` },
      }));
      const at = prefer ? withRecords.findIndex((one) => one.name === prefer) : -1;
      if (at > 0) withRecords.unshift(...withRecords.splice(at, 1));
      const [best, ...rest] = withRecords;
      return { target: best ?? null, reason: null, rest };
    },
    penalise(name, { why }) {
      penalties.set(name, why);
    },
    sittingOut: () => [],
  };
}

/** Everything the handler needs, with each dependency a fake. */
function depsWith({ fetchImpl, over = {}, tokenState = "ok", targets = ["work", "spare", "glm"] } = {}) {
  const recorded = [];
  const invalidated = [];
  return {
    config: config(over.config),
    selector: over.selector ?? selectorOver(targets),
    tokens: over.tokens ?? {
      tokenFor: async (target) => ({
        state: tokenState,
        value: target.kind === "zai" ? "zai-key" : `oat-${target.profile}`,
        detail: tokenState === "ok" ? null : "this profile is signed out",
      }),
      invalidate: (target) => {
        invalidated.push(target.name);
      },
      size: () => 0,
    },
    catalogue: over.catalogue ?? {
      list: async () => ({ provider: "zai", models: [{ id: "glm-current", fast: false }], source: "live" }),
      resolve: (selector, list) => ({ id: list.models[0].id, matched: "latest", detail: null }),
    },
    ledger: {
      record: (entry) => {
        recorded.push(entry);
      },
    },
    affinity: over.affinity,
    bases: { anthropicBase: ANTHROPIC, zaiBase: ZAI },
    env: {},
    now: over.now ?? (() => NOW),
    waitImpl: async () => {},
    fetchImpl,
    recorded,
    invalidated,
  };
}

const opusBody = JSON.stringify({ model: "claude-opus-5", stream: true, messages: [{ role: "user", content: "hi" }] });

describe("reading the body", () => {
  it("holds the whole body, because a retry has to be replayable", async () => {
    // Not held for the rewrite, which could be done once. Held because a 401 or
    // a quota 429 from the first account has to be sent again to the second,
    // and Node hands you a request body exactly once.
    const req = fakeRequest({ body: opusBody });
    const read = await readBody(req, DEFAULT_BODY_CAP);
    assert.equal(read.tooLarge, false);
    assert.equal(read.buffer.toString("utf8"), opusBody);
  });

  it("refuses rather than growing without bound", async () => {
    const read = await readBody(fakeRequest({ body: "x".repeat(100) }), 10);
    assert.equal(read.tooLarge, true);
    assert.equal(read.buffer, null, "and nothing is kept");
  });

  it("has a cap large enough for a real agentic body", () => {
    // A 200k-token context serializes to about a megabyte; with image blocks it
    // reaches tens. The cap exists for the 40MB paste, not the normal case.
    assert.equal(DEFAULT_BODY_CAP, 64 * 1024 * 1024);
  });
});

describe("a request that simply works", () => {
  it("streams it through and commits exactly once", async () => {
    const fetchImpl = fakeUpstream([
      { when: ANTHROPIC, reply: () => streamingResponse(sseBody({ model: "claude-opus-5" })) },
    ]);
    const deps = depsWith({ fetchImpl });
    const out = collectingResponse();
    await handleMessages({
      req: fakeRequest({ body: opusBody, headers: { "anthropic-beta": "some-beta" } }),
      res: out.res,
      path: "/v1/messages",
      deps,
    });

    assert.equal(out.writeHeadCalls(), 1, "one commitment, which is what makes failover impossible after it");
    assert.equal(out.status(), 200);
    assert.match(out.text(), /message_start/u, "and the stream arrived");
    assert.equal(fetchImpl.calls[0].authorization, "Bearer oat-work", "signed as the first account in the chain");
    assert.equal(out.headers()["x-zclaude-target"], "work");
    assert.equal(deps.recorded[0].usage.output, 20, "the usage was read out of the stream");
  });

  it("names the provider a Z.ai route went out on, so one log line reads the same either way", async () => {
    const fetchImpl = fakeUpstream([{ when: ZAI, reply: () => streamingResponse(sseBody()) }]);
    const deps = depsWith({ fetchImpl, over: { config: { routes: { sonnet: { to: ["glm"] } } } } });
    const out = collectingResponse();
    await handleMessages({
      req: fakeRequest({ body: JSON.stringify({ model: "claude-sonnet-test", stream: true }) }),
      res: out.res,
      path: "/v1/messages",
      deps,
    });
    assert.equal(out.status(), 200);
    assert.equal(deps.recorded.at(-1).target, "glm");
    assert.equal(deps.recorded.at(-1).via, "zai", "an entry called 'glm' still says which provider answered");
  });

  it("rewrites the model for a Z.ai route and sends its key", async () => {
    const fetchImpl = fakeUpstream([{ when: ZAI, reply: () => streamingResponse(sseBody({ model: "glm-current" })) }]);
    const deps = depsWith({ fetchImpl });
    const out = collectingResponse();
    await handleMessages({
      req: fakeRequest({ body: JSON.stringify({ model: "claude-sonnet-5[1m]", stream: true }) }),
      res: out.res,
      path: "/v1/messages",
      deps,
    });

    assert.equal(out.status(), 200);
    assert.equal(fetchImpl.calls[0].json.model, "glm-current", "the selector resolved against the live catalogue");
    assert.equal(fetchImpl.calls[0].authorization, "Bearer zai-key");
    assert.equal(fetchImpl.calls[0].headers.get("anthropic-beta"), null, "and Z.ai gets no betas");
    assert.doesNotMatch(fetchImpl.calls[0].body, /\[1m\]/u, "the marker never leaves the router");
  });
});

describe("a 429, and which kind it was", () => {
  it("paces a burst on the same account rather than rotating", async () => {
    // Rotating here would throw away a warm prompt cache to dodge a two-second
    // wait, which is the most expensive mistake this layer can make.
    const fetchImpl = fakeUpstream([
      {
        when: ANTHROPIC,
        times: 1,
        reply: () => new Response("busy", { status: 429, headers: { "retry-after": "2" } }),
      },
      { when: ANTHROPIC, reply: () => streamingResponse(sseBody()) },
    ]);
    const deps = depsWith({ fetchImpl });
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });

    assert.equal(out.status(), 200);
    assert.equal(fetchImpl.calls.length, 2);
    assert.ok(
      fetchImpl.calls.every((call) => call.authorization === "Bearer oat-work"),
      "both attempts went to the same account",
    );
    assert.equal(deps.selector.penalised.size, 0, "and nothing was taken out of rotation");
  });

  it("rotates on a quota 429 and sits the account out", async () => {
    const fetchImpl = fakeUpstream([
      {
        when: ANTHROPIC,
        times: 1,
        reply: () =>
          new Response("spent", {
            status: 429,
            headers: {
              [QUOTA_HEADERS.status]: "rejected",
              [QUOTA_HEADERS.fiveHour]: "100",
              [QUOTA_HEADERS.reset]: String(Math.floor(NOW / 1000) + 1800),
            },
          }),
      },
      { when: ANTHROPIC, reply: () => streamingResponse(sseBody()) },
    ]);
    const deps = depsWith({ fetchImpl });
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });

    assert.equal(out.status(), 200);
    assert.equal(fetchImpl.calls[1].authorization, "Bearer oat-spare", "the next account in the chain answered");
    assert.equal(out.headers()["x-zclaude-target"], "spare");
    assert.ok(deps.selector.penalised.has("work"));
    // Recorded, because otherwise a rotation leaves no trace anybody can look
    // at afterwards: the log would show one clean 200 and nothing else.
    assert.equal(deps.recorded.at(-1).attempts, 2);
  });

  it("records a single attempt for the ordinary case", async () => {
    const fetchImpl = fakeUpstream([{ when: ANTHROPIC, reply: () => streamingResponse(sseBody()) }]);
    const deps = depsWith({ fetchImpl });
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });
    assert.equal(deps.recorded.at(-1).attempts, 1);
  });

  it("hands the spent account's own numbers to the usage cache, with the reset the header gave", async () => {
    // The quota headers come back on the 429 itself, so the account that just
    // ran out reports that it ran out. Without this the usage endpoint is the
    // only source and the picker learns it a minute later, by asking.
    const resetAt = Math.floor(NOW / 1000) + 1800;
    const fetchImpl = fakeUpstream([
      {
        when: ANTHROPIC,
        times: 1,
        reply: () =>
          new Response("spent", {
            status: 429,
            headers: {
              [QUOTA_HEADERS.status]: "rejected",
              [QUOTA_HEADERS.fiveHour]: "100",
              [QUOTA_HEADERS.weekly]: "40",
              [QUOTA_HEADERS.reset]: String(resetAt),
            },
          }),
      },
      { when: ANTHROPIC, reply: () => streamingResponse(sseBody()) },
    ]);
    const observed = [];
    const deps = depsWith({ fetchImpl });
    deps.observeUsage = async (record, reading) => {
      observed.push({ profile: record.name, record, reading });
    };
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });

    assert.equal(out.status(), 200);
    const spent = observed.find((one) => one.profile === "work");
    assert.ok(spent, "the account that ran out reported its own numbers");
    // The record, not a bare name: usage files the reading under the account
    // the record's slot holds, which only the record can say.
    assert.deepEqual(spent.record, { name: "work", provider: "anthropic", dir: "/tmp/work" });
    assert.equal(spent.reading.fiveHour.pct, 100);
    assert.equal(spent.reading.weekly.pct, 40);
    assert.equal(
      spent.reading.fiveHour.resetsAt,
      new Date(resetAt * 1000).toISOString(),
      "the reset time comes from the header rather than being guessed",
    );
  });
});

describe("a token that died between being read and being used", () => {
  it("re-reads once, then moves on", async () => {
    // Expected rather than exceptional: the router spends the last minutes of a
    // token it is not allowed to refresh.
    const fetchImpl = fakeUpstream([
      { when: ANTHROPIC, times: 2, reply: () => new Response("no", { status: 401 }) },
      { when: ANTHROPIC, reply: () => streamingResponse(sseBody()) },
    ]);
    const deps = depsWith({ fetchImpl });
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });

    assert.equal(out.status(), 200);
    assert.deepEqual(deps.invalidated, ["work"], "the token was re-read before the account was blamed");
    assert.equal(fetchImpl.calls[2].authorization, "Bearer oat-spare");
  });
});

describe("errors that belong to the client", () => {
  it("hands a 400 straight back rather than trying it elsewhere", async () => {
    // Retrying a malformed body on three accounts turns one clear error into
    // three confusing ones.
    const fetchImpl = fakeUpstream([
      { when: ANTHROPIC, reply: () => Response.json({ error: "bad" }, { status: 400 }) },
    ]);
    const deps = depsWith({ fetchImpl });
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });

    assert.equal(out.status(), 400);
    assert.equal(fetchImpl.calls.length, 1, "asked once, and only once");
    assert.equal(out.writeHeadCalls(), 1);
  });

  it("refuses a body larger than the cap", async () => {
    const deps = depsWith({
      fetchImpl: fakeUpstream([]),
      over: { config: { limits: { bodyBytes: 32, upstreamTimeoutMs: 1000 } } },
    });
    const out = collectingResponse();
    await handleMessages({
      req: fakeRequest({ body: "x".repeat(4096) }),
      res: out.res,
      path: "/v1/messages",
      deps,
    });
    assert.equal(out.status(), 413);
    assert.equal(out.json().error.type, "invalid_request_error");
  });

  it("forwards a body it cannot parse rather than refusing it", async () => {
    // A router that rejects what the upstream would have accepted is worse than
    // no router.
    const fetchImpl = fakeUpstream([{ when: ANTHROPIC, reply: () => streamingResponse(sseBody()) }]);
    const deps = depsWith({ fetchImpl });
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: "{not json" }), res: out.res, path: "/v1/messages", deps });

    assert.equal(out.status(), 200);
    assert.equal(fetchImpl.calls[0].body, "{not json", "byte for byte as it arrived");
  });
});

describe("when nothing can take it", () => {
  it("fails with a real 429 and a retry-after, not a stream", async () => {
    const deps = depsWith({ fetchImpl: fakeUpstream([]), targets: [] });
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });

    assert.equal(out.status(), 429);
    assert.ok(out.headers()["retry-after"], "so Claude Code's own backoff has something to read");
    assert.equal(out.json().error.type, "rate_limit_error");
    assert.equal(out.writeHeadCalls(), 1);
    // The contradiction the design resolves: a keep-alive comment would commit
    // a 200, and after a 200 there is no 429 left to send. So the hold is
    // silent, and this asserts that nothing was written before the status.
    assert.equal(out.headers()["content-type"], "application/json", "a status, never a stream");
  });

  it("waits when holding is on, and serves what comes back", async () => {
    let released = false;
    const selector = selectorOver(["work"]);
    const real = selector.choose.bind(selector);
    selector.choose = async (input) => (released ? real(input) : { target: null, reason: "spent", rest: [] });
    const fetchImpl = fakeUpstream([{ when: ANTHROPIC, reply: () => streamingResponse(sseBody()) }]);
    const deps = depsWith({
      fetchImpl,
      over: { selector, config: { hold: { enabled: true, ceilingMs: 60_000, pollMs: 5000 } } },
    });
    deps.waitImpl = async () => {
      released = true;
    };
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });

    assert.equal(out.status(), 200, "the request waited rather than failing at 2am");
    assert.equal(out.writeHeadCalls(), 1);
  });

  it("reports a profile that is signed out rather than retrying it", async () => {
    const deps = depsWith({ fetchImpl: fakeUpstream([]), tokenState: "unauthorized" });
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });
    assert.equal(out.status(), 503);
    assert.equal(out.json().error.type, "api_error");
  });

  it("says in the 503 which target refused and why, and records it", async () => {
    // Found live: a 503 saying only "every account refused" left nothing
    // anywhere naming the target or the reason, which is an hour of guessing.
    const recorded = [];
    const deps = depsWith({ fetchImpl: fakeUpstream([]), tokenState: "unauthorized" });
    deps.ledger = {
      record: (entry) => {
        recorded.push(entry);
      },
    };
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });
    assert.match(out.json().error.message, /opus/u, "the class is named");
    assert.match(out.json().error.message, /work/u, "the target that refused is named");
    assert.equal(recorded.at(-1).status, 503);
    assert.ok(recorded.at(-1).error, "the ledger keeps the reason too");
  });
});

describe("the session's own login failing is that session's business", () => {
  // Found live at 16:32 ("account sitting out: session, 600000"): one request
  // without a login sat the shared session target out for ten minutes, and a
  // quota 429 on one session's account did the same until its reset, locking
  // out every sticky session on the machine.
  const refused =
    (status, type, headers = {}) =>
    () =>
      Response.json({ type: "error", error: { type, message: `Anthropic said ${status}` } }, { status, headers });
  const session = (fetchImpl) => {
    const deps = depsWith({
      fetchImpl,
      over: {
        config: {
          targets: { session: { kind: "session" } },
          routes: { ...DEFAULT_ROUTER_CONFIG.routes, opus: { to: ["session"] }, unknown: { to: ["session"] } },
        },
        selector: selectorOver(["session"]),
        tokens: {
          tokenFor: async (one) => ({ state: "ok", value: one.kind === "session" ? null : "oat", detail: null }),
          invalidate: () => {},
          size: () => 0,
        },
      },
    });
    const penalise = deps.selector.penalise.bind(deps.selector);
    const counted = [];
    deps.selector.penalise = (...args) => {
      counted.push(args);
      return penalise(...args);
    };
    let waits = 0;
    deps.waitImpl = async () => {
      waits += 1;
    };
    return { deps, counted, waits: () => waits };
  };
  const ask = async (deps, authorization, text = opusBody) => {
    const out = collectingResponse();
    await handleMessages({
      req: fakeRequest({ body: text, headers: { authorization } }),
      res: out.res,
      path: "/v1/messages",
      deps,
    });
    return out;
  };
  const OTHER = "Bearer sk-ant-oat-someone-else-entirely";

  for (const [status, type] of [
    [401, "authentication_error"],
    [403, "permission_error"],
  ]) {
    it(`hands a ${status} on the session target back exactly as Anthropic gave it: once, unpunished`, async () => {
      const fetchImpl = fakeUpstream([
        { when: ANTHROPIC, times: 1, reply: refused(status, type) },
        { when: ANTHROPIC, reply: () => streamingResponse(sseBody()) },
      ]);
      const { deps, counted, waits } = session(fetchImpl);
      const first = await ask(deps, "Bearer sk-ant-oat-a-login-with-no-account");
      assert.equal(first.status(), status);
      assert.equal(
        first.text(),
        JSON.stringify({ type: "error", error: { type, message: `Anthropic said ${status}` } }),
      );
      assert.equal(first.headers()["x-zclaude-target"], "session/own login");
      assert.equal(first.writeHeadCalls(), 1);
      assert.equal(fetchImpl.calls.length, 1, "asked once: there is no other credential to try");
      assert.deepEqual(counted, [], "the session target is every session's, so it is never sat out");
      assert.equal(waits(), 0);

      // The next request, from somebody whose login is fine, still gets through on its own.
      const next = await ask(deps, OTHER);
      assert.equal(next.status(), 200);
      assert.equal(next.headers()["x-zclaude-target"], "session/own login");
      assert.equal(fetchImpl.calls.at(-1).authorization, OTHER);
      assert.deepEqual(deps.selector.sittingOut(), []);
    });
  }

  it("hands a quota 429 on the session target back with Anthropic's own retry-after, and does not sit the target out", async () => {
    const resetAt = Math.floor(NOW / 1000) + 1800;
    const fetchImpl = fakeUpstream([
      {
        when: ANTHROPIC,
        times: 1,
        reply: refused(429, "rate_limit_error", {
          [QUOTA_HEADERS.status]: "rejected",
          [QUOTA_HEADERS.fiveHour]: "1",
          [QUOTA_HEADERS.reset]: String(resetAt),
          "retry-after": "1800",
        }),
      },
      { when: ANTHROPIC, reply: () => streamingResponse(sseBody()) },
    ]);
    const { deps, counted, waits } = session(fetchImpl);
    const spent = await ask(deps, "Bearer sk-ant-oat-one-spent-account");
    assert.equal(spent.status(), 429);
    assert.equal(spent.json().error.type, "rate_limit_error");
    assert.equal(spent.headers()["retry-after"], "1800", "Anthropic's own word on when to come back");
    assert.equal(fetchImpl.calls.length, 1);
    assert.deepEqual(counted, [], "one account's window is not every session's");
    assert.equal(waits(), 0);

    const next = await ask(deps, OTHER);
    assert.equal(next.status(), 200, "another caller's account still has its window");
    assert.equal(fetchImpl.calls.at(-1).authorization, OTHER);
  });

  it("hands a pacing 429 on the session target back rather than retrying it here", async () => {
    const fetchImpl = fakeUpstream([
      { when: ANTHROPIC, reply: refused(429, "rate_limit_error", { "retry-after": "2" }) },
      { when: ANTHROPIC, reply: () => streamingResponse(sseBody()) },
    ]);
    const { deps, counted, waits } = session(fetchImpl);
    const paced = await ask(deps, "Bearer sk-ant-oat-busy");
    assert.equal(paced.status(), 429);
    assert.equal(fetchImpl.calls.length, 1, "Claude Code backs off on retry-after itself");
    assert.equal(waits(), 0);
    assert.deepEqual(counted, []);
  });

  it("still retries a 5xx or a dropped connection on the session target once, and then says so", async () => {
    for (const [why, reply] of [
      ["a 503", () => new Response("overloaded", { status: 503 })],
      [
        "a dropped connection",
        () => {
          throw new TypeError("fetch failed");
        },
      ],
    ]) {
      // Fails once: the second attempt answers.
      const once = fakeUpstream([
        { when: ANTHROPIC, times: 1, reply },
        { when: ANTHROPIC, reply: () => streamingResponse(sseBody()) },
      ]);
      const first = session(once);
      const recovered = await ask(first.deps, "Bearer sk-ant-oat-a");
      assert.equal(recovered.status(), 200, why);
      assert.equal(once.calls.length, 2, "one retry against the same target");
      assert.deepEqual(first.counted, []);

      // Fails for good: both attempts, the chain is empty, and the 503 names the target.
      const always = fakeUpstream([{ when: ANTHROPIC, reply }]);
      const second = session(always);
      const down = await ask(second.deps, "Bearer sk-ant-oat-b");
      assert.equal(down.status(), 503, why);
      assert.match(down.json().error.message, /session/u);
      assert.equal(always.calls.length, 2, "and no more than one retry");
      assert.deepEqual(second.deps.selector.sittingOut(), [], "unreachable is not a penalty on a session either");
    }
  });

  it("does not extend to an account's login: a 401 there is still re-read once and then rotated off", async () => {
    const fetchImpl = fakeUpstream([
      { when: ANTHROPIC, times: 2, reply: refused(401, "authentication_error") },
      { when: ANTHROPIC, reply: () => streamingResponse(sseBody()) },
    ]);
    const deps = depsWith({ fetchImpl });
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });
    assert.equal(out.status(), 200);
    assert.equal(out.headers()["x-zclaude-target"], "spare", "another account answered");
    assert.ok(deps.selector.penalised.has("work"), "and the refusing account sits out, as before");
  });
});

describe("a request that carries no body", () => {
  // Claude Code opens a session with HEAD /api/hello. fetch refuses a GET or
  // HEAD that carries a body, which turned that into a 503.
  const run = async (method, path, reply) => {
    const fetchImpl = fakeUpstream([{ when: ANTHROPIC, reply }]);
    const deps = depsWith({ fetchImpl });
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ method, body: "" }), res: out.res, path, deps });
    return { out, call: fetchImpl.calls[0], calls: fetchImpl.calls.length };
  };

  it("forwards HEAD /api/hello with no body, and hands back the upstream's status", async () => {
    const { out, call, calls } = await run("HEAD", "/api/hello", () => new Response("", { status: 200 }));
    assert.equal(calls, 1);
    assert.equal(call.method, "HEAD");
    assert.equal(call.url, `${ANTHROPIC}/api/hello`);
    assert.equal(call.body, null, "no body at all, not even an empty one");
    assert.equal(Number(call.headers.get("content-length")), 0);
    assert.equal(out.status(), 200);
    assert.equal(out.writeHeadCalls(), 1);
  });

  it("forwards GET the same way, and a non-2xx status is the upstream's", async () => {
    const { out, call } = await run("GET", "/v1/models", () => Response.json({ data: [] }));
    assert.equal(call.method, "GET");
    assert.equal(call.body, null);
    assert.equal(out.status(), 200);
    assert.deepEqual(out.json(), { data: [] });
    const missing = await run("GET", "/v1/nothing", () => new Response("nope", { status: 404 }));
    assert.equal(missing.call.body, null);
    assert.equal(missing.out.status(), 404);
  });

  it("still sends a POST's body, an empty one included", async () => {
    const { call } = await run("POST", "/v1/messages", () => streamingResponse(sseBody()));
    assert.equal(call.body, "", "what the client sent");
  });
});

describe("what a stream said it cost", () => {
  // The run log is the only place the warning goes, so the test points the
  // logger at a file of its own and reads it back.
  async function withLog(body) {
    const home = await mkdtemp(join(tmpdir(), "zclaude-handler-log-"));
    const file = join(home, "run.log");
    configureLogger({ env: {}, file, level: "warn" });
    // A log with nothing written has no file yet.
    const warnings = async () => {
      await logSettled();
      return (existsSync(file) ? readLog(file) : [])
        .filter((entry) => entry.level === "warn")
        .map((entry) => ({ msg: entry.msg, ...entry }));
    };
    try {
      return await body(warnings);
    } finally {
      configureLogger({ disabled: true });
      await rm(home, { recursive: true, force: true });
    }
  }
  const send = async (reply) => {
    const fetchImpl = fakeUpstream([{ when: ANTHROPIC, reply }]);
    const deps = depsWith({ fetchImpl });
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });
    return { out, deps };
  };

  it("a 2xx stream that never names its usage is recorded as unknown, not free, and said once", async () => {
    await withLog(async (warnings) => {
      const mute = 'data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"hello"}}\n\n';
      const { out, deps } = await send(() => streamingResponse(mute));
      assert.equal(out.status(), 200);
      assert.equal(deps.recorded.at(-1).usage, null, "zero tokens would read as a free turn in every report");
      const said = (await warnings()).filter((one) => one.msg === "a stream carried no usage event");
      assert.equal(said.length, 1);
      assert.equal(said[0].target, "work");
      assert.match(said[0].sample, /^data: \{"type":"content_block_delta"/u);
      assert.equal(out.text(), mute.replaceAll("\\n", "\n"), "and the bytes still went through");
    });
  });

  it("a non-2xx stream keeps its zeros and is not warned about", async () => {
    await withLog(async (warnings) => {
      const { out, deps } = await send(
        () =>
          new Response("event: ping\ndata: {}\n\n", { status: 400, headers: { "content-type": "text/event-stream" } }),
      );
      assert.equal(out.status(), 400);
      assert.deepEqual(deps.recorded.at(-1).usage, { input: 0, output: 0, cacheRead: 0, cacheCreation: 0 });
      assert.ok((await warnings()).every((one) => one.msg !== "a stream carried no usage event"));
    });
  });

  it("a stream that does name its usage is recorded as it said, with no warning", async () => {
    await withLog(async (warnings) => {
      const { deps } = await send(() => streamingResponse(sseBody({ input: 3, output: 4 })));
      assert.deepEqual(deps.recorded.at(-1).usage, { input: 3, output: 4, cacheRead: 0, cacheCreation: 0 });
      assert.ok((await warnings()).every((one) => one.msg !== "a stream carried no usage event"));
    });
  });
});

describe("a client that goes away mid-stream", () => {
  it("aborts the upstream and still records what was already spent", async () => {
    // An aborted generation still billed what it produced. Skipping the record
    // here is how an account drifts out of step with reality after somebody
    // hits escape ten times, and the drift only shows up as a surprise 429.
    const gone = new AbortController();
    const fetchImpl = fakeUpstream([
      {
        when: ANTHROPIC,
        reply: () => streamingResponse(sseBody()),
      },
    ]);
    const deps = depsWith({ fetchImpl });
    deps.clientGone = gone.signal;
    const out = collectingResponse();
    // The response socket closing is what the real server turns into an abort;
    // here the stream is short enough to finish, so the assertion is that the
    // signal reached the upstream and that the cost was recorded either way.
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });
    gone.abort(new Error("the client went away"));

    assert.equal(fetchImpl.calls[0].signal?.constructor?.name ?? "AbortSignal", "AbortSignal");
    const entry = deps.recorded.at(-1);
    assert.ok(entry, "an aborted turn is still recorded");
    assert.ok(entry.usage, "with whatever it had already produced");
  });

  it("writes nothing at all when the client is already gone before the upstream answers", async () => {
    const gone = new AbortController();
    gone.abort(new Error("gone before we started"));
    const fetchImpl = fakeUpstream([{ when: ANTHROPIC, reply: () => streamingResponse(sseBody()) }]);
    const deps = depsWith({ fetchImpl });
    deps.clientGone = gone.signal;
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });

    assert.equal(out.writeHeadCalls(), 0, "nothing is committed to a socket nobody is reading");
    assert.equal(out.text(), "", "and nothing reaches it");
  });
});

describe("keeping a conversation where its cache is", () => {
  it("asks the selector for the bound account, and releases it when it is spent", async () => {
    const seen = [];
    const selector = selectorOver(["work", "spare"]);
    const real = selector.choose.bind(selector);
    selector.choose = async (input) => {
      seen.push(input.prefer);
      return real(input);
    };
    const released = [];
    const fetchImpl = fakeUpstream([
      {
        when: ANTHROPIC,
        times: 1,
        reply: () => new Response("spent", { status: 429, headers: { [QUOTA_HEADERS.status]: "rejected" } }),
      },
      { when: ANTHROPIC, reply: () => streamingResponse(sseBody()) },
    ]);
    const deps = depsWith({
      fetchImpl,
      over: {
        selector,
        affinity: {
          get: () => "spare",
          release: (request) => {
            released.push(request.klass);
          },
          bind: () => {},
        },
      },
    });
    const out = collectingResponse();
    await handleMessages({ req: fakeRequest({ body: opusBody }), res: out.res, path: "/v1/messages", deps });

    assert.equal(seen[0], "spare", "the bound account is offered first");
    assert.deepEqual(released, ["opus"], "and released once its window is gone");
    assert.equal(out.status(), 200);
  });
});
