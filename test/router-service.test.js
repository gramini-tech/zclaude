// The router as a process: finding it, adopting it, stopping it, the control
// plane's two auth schemes, the admission token it keeps across restarts, and
// the route table it re-reads without one.
//
// Everything here runs against a real loopback listener on an ephemeral port,
// because the questions being asked are about sockets, cookies and pids, and a
// fake would answer a different question. Anthropic and a local model server
// are fakes on 127.0.0.1 too: nothing here reaches a real host.

import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";
import { mkdir, mkdtemp, readFile, readdir, rm, stat, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";

import { parseCookies } from "../src/router/control.js";
import {
  ensureRouter,
  throttledObserver,
  probe,
  readRouterState,
  applyConfig,
  routerDir,
  routerStatePath,
  routerToken,
  routerUrl,
  serve,
  stopRouter,
} from "../src/router/service.js";
import { DEFAULT_ROUTER_CONFIG, writeRouterConfig } from "../src/router/config.js";
import { readLedgerFile } from "../src/router/ledger-file.js";
import { putRegistered } from "../src/profiles/registry.js";
import { sseBody } from "./router-fixtures.js";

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

/** A listener on 127.0.0.1 answering however the test says, closed cleanly afterwards. */
function startFake(answer) {
  const server = createServer(answer);
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () =>
      resolve({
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

const ANTHROPIC_BASE = "https://api.anthropic.com";
/** A fetch for `serve` that sends whatever was bound for Anthropic to a fake on 127.0.0.1. */
const viaAnthropic = (base) => (url, init) => {
  const target = String(url);
  return fetch(target.startsWith(ANTHROPIC_BASE) ? base + target.slice(ANTHROPIC_BASE.length) : target, init);
};

/** A generation from Anthropic, as a stream, naming its own model. */
const anthropicAnswer = (_req, res) => {
  res.writeHead(200, { "content-type": "text/event-stream" });
  res.end(sseBody({ model: "claude-upstream" }));
};

const tokenFile = (env) => join(routerDir(env), "token");
const mode = async (path) => (await stat(path)).mode & 0o777;
const OWN_LOGIN = "Bearer sk-ant-oat-the-callers-own-login";

/** A home of its own, so no test sees another's token or record. */
async function ownHome() {
  const home = await mkdtemp(join(tmpdir(), "zclaude-router-token-"));
  return {
    home,
    env: { ...env, ZCLAUDE_HOME: join(home, ".zclaude"), HOME: home },
    cleanup: () => rm(home, { recursive: true, force: true }),
  };
}

/** A state record for a router that is running: this process, so the pid is alive. */
async function recordRunning(env, token) {
  await mkdir(routerDir(env), { recursive: true, mode: 0o700 });
  await writeFile(
    routerStatePath(env),
    JSON.stringify({ version: 1, pid: process.pid, port: 1, token, host: hostname() }),
    { mode: 0o600 },
  );
}

describe("the admission token", () => {
  const SHAPED = /^zcr_[\w-]{20,}$/u;

  it("is minted the first time, written 0600 in a 0700 directory, and read back unchanged", async () => {
    const { env, cleanup } = await ownHome();
    try {
      const token = await routerToken(env);
      assert.match(token, SHAPED);
      assert.equal(await readFile(tokenFile(env), "utf8"), `${token}\n`);
      assert.equal(await mode(tokenFile(env)), 0o600, "the file is the bearer, so only its owner reads it");
      assert.equal(await mode(routerDir(env)), 0o700);
      assert.deepEqual(await readdir(routerDir(env)), ["token"], "the temp file went with the rename");

      const written = await stat(tokenFile(env));
      assert.equal(await routerToken(env), token, "the second start reuses it");
      assert.equal((await stat(tokenFile(env))).mtimeMs, written.mtimeMs, "and writes nothing");
    } finally {
      await cleanup();
    }
  });

  it("is minted differently each time, and never the token of another machine's router", async () => {
    const { env, cleanup } = await ownHome();
    try {
      const one = await routerToken(env);
      const two = await routerToken({ ...env, ZCLAUDE_HOME: join(env.HOME, "other") });
      assert.notEqual(one, two);
      assert.equal(await readFile(join(env.HOME, "other", "router", "token"), "utf8"), `${two}\n`);
    } finally {
      await cleanup();
    }
  });

  it("is adopted from a router zclaude 0.4.0 left running, so a token its sessions hold still admits them", async () => {
    const { env, cleanup } = await ownHome();
    try {
      const held = `zcr_${"adopted".repeat(4)}`;
      await recordRunning(env, held);
      assert.equal(await routerToken(env), held);
      assert.equal(await readFile(tokenFile(env), "utf8"), `${held}\n`, "and kept on disk for the next start");
    } finally {
      await cleanup();
    }
  });

  it("is minted when the record's token is not one of ours, and when no router is recorded", async () => {
    const { env, cleanup } = await ownHome();
    try {
      await recordRunning(env, "t0k-not-ours");
      const minted = await routerToken(env);
      assert.match(minted, SHAPED);
      assert.notEqual(minted, "t0k-not-ours");

      const other = join(env.HOME, "second");
      const fresh = await routerToken({ ...env, ZCLAUDE_HOME: other });
      assert.match(fresh, SHAPED, "no file, no record: a new one");
    } finally {
      await cleanup();
    }
  });

  it("is the file's when both exist: a record from before an upgrade never replaces what is held", async () => {
    const { env, cleanup } = await ownHome();
    try {
      const held = await routerToken(env);
      await recordRunning(env, `zcr_${"older".repeat(5)}`);
      assert.equal(await routerToken(env), held);
    } finally {
      await cleanup();
    }
  });

  it("replaces a file that is not a token, with a fresh one", async () => {
    const { env, cleanup } = await ownHome();
    try {
      for (const text of ["", "   \n", "not-a-token", "zcr_short", `${"x".repeat(4000)}\n`, '{"token":"zcr"}']) {
        await mkdir(routerDir(env), { recursive: true, mode: 0o700 });
        await writeFile(tokenFile(env), text, { mode: 0o600 });
        const token = await routerToken(env);
        assert.match(token, SHAPED, JSON.stringify(text.slice(0, 30)));
        assert.equal(await readFile(tokenFile(env), "utf8"), `${token}\n`, "the junk is gone");
        assert.equal(await mode(tokenFile(env)), 0o600, "even when the file was left more open");
      }
    } finally {
      await cleanup();
    }
  });

  it("accepts a held token with whitespace around it", async () => {
    const { env, cleanup } = await ownHome();
    try {
      const held = await routerToken(env);
      await writeFile(tokenFile(env), `  ${held}  \n\n`);
      assert.equal(await routerToken(env), held);
    } finally {
      await cleanup();
    }
  });
});

describe("a shared router across restarts", () => {
  // The server stands in for opus, so by the default table nothing goes to it:
  // a request reaches it only once the table routes opus to the alternates.
  const OPUS = "claude-opus-5";
  // A model nobody can class, which the default table sends to the session alone.
  const MYSTERY = "mystery-model";
  const toServer = { ...DEFAULT_ROUTER_CONFIG.routes, opus: { to: ["alternates", "session"] } };
  /** A shared router's home with a local model server registered, and both upstreams faked. */
  async function rig(config) {
    const { env, cleanup } = await ownHome();
    const anthropic = await startFake(anthropicAnswer);
    const ml = await startFake((req, res) => {
      if (req.url === "/v1/models") {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ data: [{ id: "qwen-local", max_model_len: 32_768 }] }));
        return;
      }
      res.writeHead(200, { "content-type": "text/event-stream" });
      res.end(sseBody({ model: "qwen-local" }));
    });
    await putRegistered(
      {
        name: "ml",
        provider: "vllm",
        url: ml.base,
        model: { id: "qwen-local", contextWindow: 32_768, tools: false },
        equivalent: "opus",
      },
      env,
    );
    await writeRouterConfig(config, { env });
    const fetchImpl = viaAnthropic(anthropic.base);
    const ask = async (router, { token = router.token, model = OPUS, system } = {}) => {
      const response = await fetch(`${router.url}/v1/messages`, {
        method: "POST",
        headers: { "content-type": "application/json", authorization: OWN_LOGIN, "x-zclaude-token": token },
        body: JSON.stringify({
          model,
          stream: true,
          max_tokens: 64,
          ...(system && { system }),
          messages: [{ role: "user", content: "hi" }],
        }),
      });
      const text = await response.text();
      return { status: response.status, target: response.headers.get("x-zclaude-target"), text };
    };
    return {
      env,
      fetchImpl,
      ask,
      cleanup: async () => {
        await anthropic.close();
        await ml.close();
        await cleanup();
      },
    };
  }
  const quiet = {
    ...DEFAULT_ROUTER_CONFIG,
    hold: { enabled: false, ceilingMs: 0, pollMs: 500 },
    affinity: { enabled: false, ttlMs: 300_000 },
  };

  it("keeps one token: the second start answers a session that still holds the first's", async () => {
    // A router that minted a new token on each start (a crash, an upgrade, a
    // kickstart) answered every session already running with a 401 until it
    // was restarted itself.
    const r = await rig(quiet);
    let first;
    let second;
    try {
      first = await serve({ env: r.env, port: 0, signals: false, fetchImpl: r.fetchImpl });
      const held = first.token;
      assert.match(held, /^zcr_/u);
      assert.equal((await readRouterState(r.env)).token, held, "the record carries it to a launch");
      assert.equal((await r.ask(first)).target, "session/own login");
      await first.close();

      // The table now routes opus to the server, which tells an admitted
      // session from one that is only passed through.
      await writeRouterConfig({ ...quiet, routes: toServer }, { env: r.env });
      second = await serve({ env: r.env, port: 0, signals: false, fetchImpl: r.fetchImpl });
      assert.equal(second.token, held, "the same token after a restart");
      assert.equal((await readRouterState(r.env)).token, held);
      const still = await r.ask(second, { token: held });
      assert.equal(still.status, 200, "admitted, not passed through and not refused");
      assert.equal(still.target, "ml", "and routed by the table: the server answers it");
      assert.match(still.text, /qwen-local/u);
      const stranger = await r.ask(second, { token: `zcr_${"not".repeat(12)}` });
      assert.equal(stranger.status, 200);
      assert.equal(stranger.target, "session/own login", "a token from another router only costs the routing");

      // A private router is nobody's to adopt, so it still mints its own.
      const private_ = await serve({ env: r.env, port: 0, shared: false, signals: false, fetchImpl: r.fetchImpl });
      try {
        assert.notEqual(private_.token, held);
        assert.equal(await readFile(tokenFile(r.env), "utf8"), `${held}\n`, "and leaves the shared one alone");
      } finally {
        await private_.close();
      }
    } finally {
      await first?.close();
      await second?.close();
      await r.cleanup();
    }
  });

  it("re-reads its route table when the file changes, with no restart", async () => {
    const r = await rig(quiet);
    const router = await serve({ env: r.env, port: 0, signals: false, fetchImpl: r.fetchImpl });
    /** Ask until the answer changes shape, and say whether it did within the wait. */
    const until = async (request, changed, waitMs = 3500) => {
      const deadline = Date.now() + waitMs;
      let last;
      do {
        last = await request();
        if (changed(last)) return { last, inTime: true };
        await sleep(50);
      } while (Date.now() < deadline);
      return { last, inTime: false };
    };
    try {
      const before = await r.ask(router);
      assert.equal(before.target, "session/own login", "opus goes to the session until told otherwise");
      assert.equal((await r.ask(router, { model: MYSTERY })).target, "session/own login");

      // `zclaude router on --balanced` writes the table: nothing else happens.
      await writeRouterConfig({ ...quiet, anthropic: "balanced", routes: toServer }, { env: r.env });
      const routes = await until(
        () => r.ask(router),
        (one) => one.target === "ml",
      );
      assert.ok(routes.inTime, `the server was never offered the request: ${JSON.stringify(routes.last)}`);
      assert.equal(routes.last.status, 200);
      // In balanced mode the session slot is an account, and no account is
      // registered here: the session's own login is no longer a target.
      const mode = await until(
        () => r.ask(router, { model: MYSTERY }),
        (one) => one.status !== 200,
      );
      assert.ok(mode.inTime, `still on the session's own login: ${JSON.stringify(mode.last)}`);
      assert.equal(mode.last.status, 429);
      assert.match(mode.last.text, /every account for this class of model is spent/u);

      // An edit back to sticky applies the same way, and the port never moved.
      await writeRouterConfig(quiet, { env: r.env });
      const back = await until(
        () => r.ask(router, { model: MYSTERY }),
        (one) => one.status === 200 && one.target === "session/own login",
      );
      assert.ok(back.inTime, `never came back: ${JSON.stringify(back.last)}`);
      assert.equal(
        (
          await until(
            () => r.ask(router),
            (one) => one.target === "session/own login",
          )
        ).inTime,
        true,
      );
      assert.equal((await readRouterState(r.env)).port, router.port);
    } finally {
      await router.close();
      await r.cleanup();
    }
  });

  it("watches only while it serves: a private router keeps the table it started with", async () => {
    const r = await rig(quiet);
    const router = await serve({ env: r.env, port: 0, shared: false, signals: false, fetchImpl: r.fetchImpl });
    try {
      await writeRouterConfig({ ...quiet, routes: toServer }, { env: r.env });
      await sleep(2600);
      const out = await r.ask(router);
      assert.equal(
        out.target,
        "session/own login",
        "an in-process router lives as long as one session and reads its table once",
      );
    } finally {
      await router.close();
      await r.cleanup();
    }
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
    // Anthropic refuses this login, as the real one would a made-up one.
    const anthropic = await startFake((_req, res) => {
      res.writeHead(401, { "content-type": "application/json" });
      res.end(JSON.stringify({ type: "error", error: { type: "authentication_error", message: "invalid x-api-key" } }));
    });
    const router = await serve({
      env: ownEnv,
      port: 0,
      shared: false,
      signals: false,
      fetchImpl: viaAnthropic(anthropic.base),
    });
    try {
      assert.equal(router.ledger, undefined);
      const response = await ask(router);
      await response.arrayBuffer();
      assert.equal(response.status, 401, "the session's own login was refused, and that answer is its own");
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
      await anthropic.close();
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

describe("a changed route table reaching the running router", () => {
  it("lands in the one config object every request reads, and its affinity settings in the affinity store", () => {
    const config = { enabled: true, anthropic: "sticky", routes: { haiku: { to: ["alternates"] } } };
    const seen = [];
    const apply = applyConfig({
      config,
      affinity: {
        configure: (settings) => {
          seen.push(settings);
        },
      },
    });
    const held = config;
    apply({ enabled: true, anthropic: "balanced", routes: { haiku: { to: ["session"] } }, affinity: { ttlMs: 9 } });
    assert.equal(config, held, "mutated in place: the page and the file never hold two tables");
    assert.equal(config.anthropic, "balanced");
    assert.deepEqual(config.routes.haiku.to, ["session"]);
    assert.deepEqual(seen, [{ ttlMs: 9 }]);
  });
});
