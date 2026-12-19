// The router as a process: finding it, adopting it, stopping it, and the
// control plane's two auth schemes.
//
// Everything here runs against a real loopback listener on an ephemeral port,
// because the questions being asked are about sockets, cookies and pids, and a
// fake would answer a different question.

import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";

import { parseCookies } from "../src/router/control.js";
import {
  ensureRouter,
  throttledObserver,
  probe,
  readRouterState,
  routerDir,
  routerStatePath,
  routerUrl,
  serve,
  stopRouter,
} from "../src/router/service.js";
import { DEFAULT_ROUTER_CONFIG, writeRouterConfig } from "../src/router/config.js";
import { readLedgerFile } from "../src/router/ledger-file.js";

const home = await mkdtemp(join(tmpdir(), "zclaude-router-service-"));
const env = { ...process.env, ZCLAUDE_HOME: home, HOME: home, ZCLAUDE_NO_KEYCHAIN: "1" };
await mkdir(routerDir(env), { recursive: true });

after(async () => {
  await rm(home, { recursive: true, force: true });
});

/** A router on an ephemeral port with no shared state file. */
async function ephemeral(overrides = {}) {
  return serve({ env, port: 0, shared: false, signals: false, ...overrides });
}

describe("readRouterState", () => {
  it("is null when nothing was written", async () => {
    assert.equal(await readRouterState(env), null);
  });

  it("clears a record whose process is gone", async () => {
    const path = routerStatePath(env);
    // A pid that cannot exist: the kernel's maximum is far below this.
    await writeFile(
      path,
      JSON.stringify({ version: 1, pid: 2_147_483_647, port: 1234, token: "x", host: hostname() }),
      "utf8",
    );
    assert.equal(await readRouterState(env), null);
    await assert.rejects(readFile(path, "utf8"), /ENOENT/u);
  });

  it("ignores a record another machine wrote", async () => {
    await writeFile(
      routerStatePath(env),
      JSON.stringify({ version: 1, pid: process.pid, port: 1234, token: "x", host: "some-other-box" }),
      "utf8",
    );
    assert.equal(await readRouterState(env), null);
  });
});

describe("a shared router", () => {
  it("records where it is, answers a probe, and clears the record when it stops", async () => {
    const running = await serve({ env, port: 0, signals: false });
    try {
      const state = await readRouterState(env);
      assert.equal(state.port, running.port);
      assert.equal(state.pid, process.pid);
      const health = await probe(routerUrl(state));
      assert.equal(health.ok, true);
      assert.equal(health.port, running.port);
    } finally {
      await running.close();
    }
    assert.equal(await readRouterState(env), null);
  });

  it("reports nothing to stop when nothing is running", async () => {
    const stopped = await stopRouter({ env });
    assert.equal(stopped.stopped, false);
    assert.match(stopped.reason, /nothing is running/u);
  });

  it("refuses a port that something else already holds, rather than moving", async () => {
    const first = await serve({ env, port: 0, signals: false });
    try {
      await assert.rejects(
        serve({ env, port: first.port, shared: false, signals: false }),
        /already held by a zclaude router/u,
      );
    } finally {
      await first.close();
    }
  });
});

describe("ensureRouter", () => {
  it("adopts the shared router, and closing the adoption leaves it running", async () => {
    const shared = await serve({ env, port: 0, signals: false });
    try {
      const taken = await ensureRouter({ env });
      assert.equal(taken.adopted, true);
      assert.equal(taken.url, shared.url);
      assert.equal(taken.token, shared.token);
      // A session that did not start it must not be able to stop it.
      await taken.close();
      assert.ok(await probe(shared.url), "the adopted router is still answering");
    } finally {
      await shared.close();
    }
  });

  it("never starts a private router: with nothing running it asks the service, then returns null", async () => {
    let asked = 0;
    const found = await ensureRouter({
      env,
      waitMs: 60,
      pollMs: 20,
      startImpl: async () => {
        asked += 1;
        return false;
      },
    });
    assert.equal(found, null);
    assert.equal(asked, 1, "the service manager was asked exactly once");
    assert.equal(await readRouterState(env), null, "no private router left a state file");
  });

  it("adopts the router that the service brought up while it polled", async () => {
    let shared;
    const found = await ensureRouter({
      env,
      waitMs: 3000,
      pollMs: 20,
      startImpl: async () => {
        shared = await serve({ env, port: 0, signals: false });
        return true;
      },
    });
    try {
      assert.equal(found.adopted, true);
      assert.equal(found.url, shared.url);
    } finally {
      await shared.close();
    }
  });

  it("does not ask the service when a router already answers", async () => {
    const shared = await serve({ env, port: 0, signals: false });
    try {
      const found = await ensureRouter({
        env,
        startImpl: async () => {
          throw new Error("must not be asked");
        },
      });
      assert.equal(found.url, shared.url);
    } finally {
      await shared.close();
    }
  });

  it("treats a recorded router that has gone without clearing up as absent", async () => {
    // A `kill -9` leaves the file behind naming a port nothing is listening on.
    await writeFile(
      routerStatePath(env),
      JSON.stringify({ version: 1, pid: process.pid, port: 1, token: "stale", host: hostname() }),
      "utf8",
    );
    try {
      const found = await ensureRouter({ env, waitMs: 60, pollMs: 20, startImpl: async () => false });
      assert.equal(found, null);
    } finally {
      await rm(routerStatePath(env), { force: true });
    }
  });
});

describe("the control plane", () => {
  let router;

  before(async () => {
    router = await ephemeral();
  });
  after(async () => {
    await router?.close();
  });

  const get = (path, headers = {}) => fetch(`${router.url}${path}`, { headers, redirect: "manual" });

  it("answers healthz without any credential, because that is what a probe is", async () => {
    const response = await get("/__zclaude/healthz");
    assert.equal(response.status, 200);
    assert.equal((await response.json()).ok, true);
  });

  it("refuses a control request with no bearer and no cookie", async () => {
    const response = await get("/__zclaude/api/state");
    assert.equal(response.status, 401);
  });

  it("answers the CLI's bearer", async () => {
    const response = await get("/__zclaude/api/state", { authorization: `Bearer ${router.token}` });
    assert.equal(response.status, 200);
    const body = await response.json();
    assert.equal(body.router.port, router.port);
    assert.ok(Array.isArray(body.classes));
  });

  it("refuses a Host header that is not us, which is the rebinding defence", async () => {
    // `fetch` drops a forbidden Host header, so this goes over a raw socket.
    const { request } = await import("node:http");
    const status = await new Promise((resolve, reject) => {
      const client = request(
        { host: "127.0.0.1", port: router.port, path: "/__zclaude/api/state", headers: { host: "evil.example" } },
        (response) => {
          response.resume();
          resolve(response.statusCode);
        },
      );
      client.on("error", reject);
      client.end();
    });
    assert.equal(status, 403);
  });

  it("only mints a ticket for the bearer, and the ticket works exactly once", async () => {
    const refused = await fetch(`${router.url}/__zclaude/ticket`, { method: "POST" });
    assert.equal(refused.status, 401);

    const minted = await fetch(`${router.url}/__zclaude/ticket`, {
      method: "POST",
      headers: { authorization: `Bearer ${router.token}` },
    });
    const { ticket, url } = await minted.json();
    assert.match(url, /\/__zclaude\/ui\?ticket=/u);

    const first = await get(`/__zclaude/ui?ticket=${ticket}`);
    assert.equal(first.status, 303);
    const cookies = first.headers.getSetCookie();
    assert.equal(cookies.length, 2);
    assert.ok(cookies.some((one) => one.includes("HttpOnly")));
    // The CSRF half must be readable, or the page cannot echo it in a header.
    assert.ok(cookies.some((one) => one.startsWith("zclaude_router_csrf=") && !one.includes("HttpOnly")));

    const second = await get(`/__zclaude/ui?ticket=${ticket}`);
    assert.equal(second.status, 403);
  });

  it("serves the page to a redeemed cookie and refuses a write without the CSRF header", async () => {
    const minted = await fetch(`${router.url}/__zclaude/ticket`, {
      method: "POST",
      headers: { authorization: `Bearer ${router.token}` },
    });
    const { ticket } = await minted.json();
    const exchange = await get(`/__zclaude/ui?ticket=${ticket}`);
    const jar = exchange.headers
      .getSetCookie()
      .map((one) => one.split(";", 1)[0])
      .join("; ");
    const csrf = parseCookies(jar).get("zclaude_router_csrf");
    assert.ok(csrf);

    const page = await get("/__zclaude/ui", { cookie: jar });
    assert.equal(page.status, 200);
    assert.match(page.headers.get("content-type"), /text\/html/u);
    assert.match(page.headers.get("content-security-policy"), /script-src 'self'/u);

    const body = JSON.stringify({ routes: { unknown: { to: ["any"] } } });
    const noHeader = await fetch(`${router.url}/__zclaude/api/routes`, {
      method: "PUT",
      headers: { cookie: jar, "content-type": "application/json" },
      body,
    });
    assert.equal(noHeader.status, 403);

    const wrongOrigin = await fetch(`${router.url}/__zclaude/api/routes`, {
      method: "PUT",
      headers: { cookie: jar, "content-type": "application/json", "x-zclaude-csrf": csrf, origin: "https://evil.test" },
      body,
    });
    assert.equal(wrongOrigin.status, 403);

    const accepted = await fetch(`${router.url}/__zclaude/api/routes`, {
      method: "PUT",
      headers: { cookie: jar, "content-type": "application/json", "x-zclaude-csrf": csrf, origin: router.url },
      body,
    });
    assert.equal(accepted.status, 200);
  });

  const readTable = async () => JSON.parse(await readFile(join(home, "router.json"), "utf8"));

  it("applies nothing when a proposed table names a target that does not exist", async () => {
    const untouched = await readTable();
    const response = await fetch(`${router.url}/__zclaude/api/routes`, {
      method: "PUT",
      headers: { authorization: `Bearer ${router.token}`, "content-type": "application/json" },
      body: JSON.stringify({ routes: { sonnet: { to: ["nowhere"] } } }),
    });
    assert.equal(response.status, 422);
    const answer = await response.json();
    assert.equal(answer.ok, false);
    assert.match(answer.errors[0].message, /there is no target named "nowhere"/u);
    assert.deepEqual(await readTable(), untouched);
  });

  it("serves the asset map and nothing outside it", async () => {
    const good = await get("/__zclaude/ui/app.css", { authorization: `Bearer ${router.token}` });
    assert.equal(good.status, 200);
    // The map is the allowlist. A name that is a real file in that directory
    // but is not in the map is still a 404, which is what makes a path join
    // impossible to reintroduce by accident.
    for (const path of ["/__zclaude/ui/app.html", "/__zclaude/ui/nope.js", "/__zclaude/api/nothing"]) {
      const response = await get(path, { authorization: `Bearer ${router.token}` });
      assert.equal(response.status, 404, path);
    }
  });

  it("names the route table it read, so the page can say which file to edit", async () => {
    await writeRouterConfig(
      {
        version: 1,
        enabled: false,
        mode: "session",
        port: 34_317,
        targets: { any: { kind: "anthropic", profile: "auto" } },
        routes: { unknown: { to: ["any"] } },
      },
      { env },
    );
    const response = await get("/__zclaude/api/state", { authorization: `Bearer ${router.token}` });
    const body = await response.json();
    assert.equal(body.config.path, join(home, "router.json"));
  });
});

describe("throttledObserver", () => {
  // These headers arrive on every answer, and an agentic session produces
  // several a second. Writing each one is a lock acquire and a rewrite of a
  // file the menu, the watcher and the editor extension all share.
  const reading = (fiveHour, weekly = 0) => ({ fiveHour: { pct: fiveHour }, weekly: { pct: weekly } });
  const rec = (name) => ({ name, provider: "anthropic", dir: `/x/${name}` });

  it("writes the first reading it sees", async () => {
    const seen = [];
    const observe = throttledObserver(async (record, one) => {
      seen.push([record.name, one.fiveHour.pct]);
    });
    await observe(rec("work"), reading(10), { now: 0 });
    assert.deepEqual(seen, [["work", 10]]);
  });

  it("skips a reading that has barely moved and is barely older", async () => {
    const seen = [];
    const observe = throttledObserver(async (profile, one) => {
      seen.push(one.fiveHour.pct);
    });
    await observe(rec("work"), reading(10), { now: 0 });
    await observe(rec("work"), reading(10.4), { now: 1000 });
    await observe(rec("work"), reading(10.9), { now: 5000 });
    assert.deepEqual(seen, [10], "three responses, one write");
  });

  it("writes when a percentage actually moves", async () => {
    const seen = [];
    const observe = throttledObserver(async (profile, one) => {
      seen.push(one.fiveHour.pct);
    });
    await observe(rec("work"), reading(10), { now: 0 });
    await observe(rec("work"), reading(12), { now: 500 });
    assert.deepEqual(seen, [10, 12]);
  });

  it("writes eventually even when nothing moves, so a reading is never stale for long", async () => {
    const seen = [];
    const observe = throttledObserver(async (profile, one) => {
      seen.push(one.fiveHour.pct);
    });
    await observe(rec("work"), reading(10), { now: 0 });
    await observe(rec("work"), reading(10), { now: 40_000 });
    assert.equal(seen.length, 2);
  });

  it("keeps one account's traffic from silencing another's", async () => {
    const seen = [];
    const observe = throttledObserver(async (record) => {
      seen.push(record.name);
    });
    await observe(rec("work"), reading(10), { now: 0 });
    await observe(rec("spare"), reading(10), { now: 10 });
    assert.deepEqual(seen, ["work", "spare"]);
  });
});

describe("parseCookies", () => {
  it("reads a pair, ignores junk, and decodes a value", () => {
    const found = parseCookies("a=1; b=%2Fx; broken; =empty");
    assert.equal(found.get("a"), "1");
    assert.equal(found.get("b"), "/x");
    assert.equal(found.size, 2);
  });

  it("is empty for nothing at all", () => {
    assert.equal(parseCookies(undefined).size, 0);
  });
});

// The throttle is keyed by the slot's name (one slot, one stream of headers),
// but what it forwards is the record, so usage can file the reading under the
// account that slot holds when the reading lands.
describe("throttledObserver and the account", () => {
  const reading = (fiveHour) => ({ fiveHour: { pct: fiveHour }, weekly: { pct: 0 } });

  it("passes the record itself and the options on, untouched", async () => {
    const calls = [];
    const observe = throttledObserver(async (...args) => {
      calls.push(args);
    });
    const record = { name: "work", provider: "anthropic", dir: "/x/work" };
    const options = { now: 7, env: { HOME: "/h" } };
    await observe(record, reading(10), options);
    assert.equal(calls.length, 1);
    assert.equal(calls[0][0], record, "the same object, not a copy or a name");
    assert.equal(calls[0][2], options);
  });

  it("throttles by the record's name, so two records of one slot share a throttle", async () => {
    const seen = [];
    const observe = throttledObserver(async (record) => {
      seen.push(record.name);
    });
    await observe({ name: "claude", dir: "/a" }, reading(10), { now: 0 });
    await observe({ name: "claude", dir: "/a" }, reading(10), { now: 10 });
    await observe({ name: "other", dir: "/b" }, reading(10), { now: 20 });
    assert.deepEqual(seen, ["claude", "other"]);
  });

  it("does not throw for a missing record and forwards nothing it should not", async () => {
    const seen = [];
    const observe = throttledObserver(async (record) => {
      seen.push(record);
    });
    await observe(null, reading(10), { now: 0 });
    assert.deepEqual(seen, [null], "the filing function is the one that refuses a record with no name");
  });
});

describe("the shared ledger file", () => {
  const rest = { ...DEFAULT_ROUTER_CONFIG, enabled: true, hold: { enabled: false, ceilingMs: 0, pollMs: 500 } };
  const ask = (router) =>
    fetch(`${router.url}/v1/messages`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-zclaude-token": router.token,
        authorization: "Bearer sk-ant-session-own-login",
        "anthropic-version": "2023-06-01",
      },
      body: JSON.stringify({ model: "claude-opus-5-5", max_tokens: 5, messages: [{ role: "user", content: "hi" }] }),
    });

  it("takes no config and returns no ledger: the file's table rules, the shared file records", async () => {
    const own = await mkdtemp(join(tmpdir(), "zclaude-serve-file-"));
    const ownEnv = { ...env, ZCLAUDE_HOME: join(own, ".zclaude"), HOME: own };
    await mkdir(routerDir(ownEnv), { recursive: true });
    await writeRouterConfig(rest, { env: ownEnv });
    const router = await serve({ env: ownEnv, port: 0, shared: false, signals: false });
    try {
      assert.equal(router.ledger, undefined);
      const response = await ask(router);
      await response.arrayBuffer();
      assert.ok(response.status >= 400, "no account can answer here");
      // The append is not awaited by the request, so wait for it.
      let entries = [];
      for (let tries = 0; tries < 100 && entries.length === 0; tries += 1) {
        entries = await readLedgerFile({ env: ownEnv });
        if (entries.length === 0) await sleep(20);
      }
      assert.equal(entries.length, 1);
      assert.equal(entries[0].klass, "opus");
      assert.equal(entries[0].status, response.status);
    } finally {
      await router.close();
      await rm(own, { recursive: true, force: true });
    }
  });

  it("starts from the affinity file a previous router left", async () => {
    const own = await mkdtemp(join(tmpdir(), "zclaude-serve-affinity-"));
    const ownEnv = { ...env, ZCLAUDE_HOME: join(own, ".zclaude"), HOME: own };
    await mkdir(routerDir(ownEnv), { recursive: true });
    await writeRouterConfig(rest, { env: ownEnv });
    // A torn file is a cold start, not a failed start.
    await writeFile(join(routerDir(ownEnv), "affinity.json"), '[["k", {', "utf8");
    const router = await serve({ env: ownEnv, port: 0, shared: false, signals: false });
    assert.ok(await probe(router.url));
    await router.close();
    await rm(own, { recursive: true, force: true });
  });
});
