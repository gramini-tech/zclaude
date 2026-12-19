// `zclaude router` from the outside: what it prints, what it writes, and what
// it refuses.
//
// Everything runs against a temporary ZCLAUDE_HOME and HOME, so no test here
// can reach a real route table, a real profile or a real Keychain. The service
// manager is never reached either: PATH holds only stub `launchctl` and
// `systemctl` scripts that log their arguments, and `execFile` resolves
// commands through the env it is given. A local model server is a fake one on
// 127.0.0.1, registered as a profile (`account add --provider vllm`), which is
// the only place the router reads servers from.

import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";
import { chmod, mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { after, beforeEach, describe, it, mock } from "node:test";

import {
  PASSTHROUGH_RISK,
  ROUTER_RISK,
  ROUTER_SUBCOMMANDS,
  TERMS_URL,
  acceptRisk,
  cmdRouterGroup,
  routesAnthropic,
  servingLines,
} from "../src/router-commands.js";
import { agentPath, unitPath } from "../src/router/daemon.js";
import { DEFAULT_ROUTER_CONFIG, ROUTE_CLASSES, loadRouterConfig, routerConfigPath } from "../src/router/config.js";
import { appendLedgerEntry } from "../src/router/ledger-file.js";
import { routerStatePath } from "../src/router/state.js";
import { putRegistered, registryPath, removeRegistered } from "../src/profiles/registry.js";
import { readAccounts, setActive } from "../src/active.js";
import { recordSession } from "../src/sessions/store.js";
import { captureOutput } from "./helpers.js";

const home = await mkdtemp(join(tmpdir(), "zclaude-router-cli-"));
const bin = join(home, "stubs");
const stubLog = join(home, "service-manager.log");
await mkdir(bin, { recursive: true });
for (const name of ["launchctl", "systemctl"]) {
  await writeFile(join(bin, name), `#!/bin/sh\necho "${name} $@" >> "${stubLog}"\nexit 0\n`);
  await chmod(join(bin, name), 0o755);
}
const env = {
  ...process.env,
  ZCLAUDE_HOME: home,
  HOME: home,
  XDG_CONFIG_HOME: join(home, ".config"),
  PATH: bin,
  ZCLAUDE_NO_KEYCHAIN: "1",
  NO_COLOR: "1",
};

after(async () => {
  await rm(home, { recursive: true, force: true });
});

beforeEach(async () => {
  await rm(routerConfigPath(env), { force: true });
  await rm(routerStatePath(env), { force: true });
  await rm(stubLog, { force: true });
  await rm(join(home, "Library"), { recursive: true, force: true });
  await rm(join(home, ".config"), { recursive: true, force: true });
  await rm(join(home, "router", "ledger.jsonl"), { force: true });
  await rm(registryPath(env), { force: true });
});

/** What the stub service managers were asked, one line per call. */
async function serviceCalls() {
  return (await readFile(stubLog, "utf8").catch(() => "")).split("\n").filter(Boolean);
}

/** Run one subcommand and collect everything it printed, on both streams. */
async function run(args, options = {}, deps = {}) {
  const { out, err, value } = await captureOutput(() => cmdRouterGroup({ options: { args, ...options }, env }, deps));
  return { code: value, out, err };
}

/** A listener that answers the router's healthz, recorded as the machine's router. */
async function fakeRouter() {
  const server = createServer((req, res) => {
    res.setHeader("content-type", "application/json");
    res.end(JSON.stringify({ ok: true, port: server.address().port, pid: process.pid, uptimeMs: 1, served: 0 }));
  });
  await new Promise((resolve) => {
    server.listen(0, "127.0.0.1", resolve);
  });
  const { port } = server.address();
  await mkdir(join(home, "router"), { recursive: true });
  await writeFile(
    routerStatePath(env),
    JSON.stringify({ version: 1, pid: process.pid, port, token: "t0k", host: hostname() }),
  );
  return {
    port,
    close: () =>
      new Promise((resolve) => {
        server.close(resolve);
      }),
  };
}

/**
 * A model server: /v1/models, and /v1/messages answering a tool probe the way
 * vLLM does with and without --enable-auto-tool-choice.
 */
async function fakeVllm({ tools, models = [{ id: "qwen3", max_model_len: 32_768 }] }) {
  const seen = [];
  const server = createServer((req, res) => {
    let body = "";
    req.on("data", (chunk) => {
      body += chunk;
    });
    req.on("end", () => {
      seen.push({ method: req.method, url: req.url, body });
      res.setHeader("content-type", "application/json");
      if (req.url === "/v1/models") {
        res.end(JSON.stringify({ data: models }));
      } else if (tools) {
        res.end(JSON.stringify({ content: [{ type: "tool_use", id: "t", name: "read_file", input: {} }] }));
      } else {
        res.statusCode = 400;
        res.end(JSON.stringify({ error: { message: '"auto" tool choice requires --enable-auto-tool-choice' } }));
      }
    });
  });
  await new Promise((resolve) => {
    server.listen(0, "127.0.0.1", resolve);
  });
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    seen,
    close: () =>
      new Promise((resolve) => {
        server.close(resolve);
      }),
  };
}

describe("zclaude router status", () => {
  it("is the default subcommand and says routing is off with nothing running", async () => {
    const { out } = await run([]);
    assert.match(out, /^Router off$/mu);
    assert.match(out, /→ zclaude router on/u, "with the command that turns it on");
    assert.match(out, /process\s+not running/u);
    for (const klass of ROUTE_CLASSES) assert.match(out, new RegExp(klass, "u"));
  });

  it("reports enabled, the mode, both consent texts and the alternates as JSON", async () => {
    const { out } = await run(["status"], { json: true });
    const body = JSON.parse(out);
    assert.equal(body.enabled, false);
    assert.equal(body.anthropic, "sticky");
    assert.equal(body.config.exists, false);
    assert.equal(body.running, null);
    assert.deepEqual(body.risk, { sticky: [...PASSTHROUGH_RISK], balanced: [...ROUTER_RISK] });
    assert.deepEqual(body.alternates, []);
    assert.deepEqual(body.routes.unknown.to, ["own login"]);
    assert.equal(body.mode, undefined, "there is no session/machine mode any more");
  });

  it("shows a recorded router that answers, and one that does not", async () => {
    const fake = await fakeRouter();
    try {
      const up = JSON.parse((await run(["status"], { json: true })).out);
      assert.equal(up.running.port, fake.port);
      assert.equal(up.running.live, true);
    } finally {
      await fake.close();
    }
    const down = JSON.parse((await run(["status"], { json: true })).out);
    assert.equal(down.running.live, false);
  });

  it("lists a registered server as an alternate, reachable or not, ahead of each Z.ai profile", async () => {
    const vllm = await fakeVllm({ tools: false });
    await putRegistered(
      {
        name: "ml",
        provider: "vllm",
        url: vllm.url,
        network: "machine",
        model: { id: "qwen3", contextWindow: 32_768, tools: false },
        equivalent: "sonnet",
      },
      env,
    );
    await putRegistered({ name: "glm", provider: "zai", dir: join(home, "glm") }, env);
    try {
      const up = JSON.parse((await run(["status"], { json: true })).out);
      assert.deepEqual(up.alternates, [
        {
          name: "ml",
          kind: "local",
          up: true,
          detail: `local (this machine) at ${vllm.url}: qwen3 as sonnet (32768 tokens, no tools) and below`,
        },
        // Named as the selector names its target, so one line reads the same everywhere.
        { name: "glm.glm", kind: "zai", up: null, detail: "Z.ai GLM: latest for sonnet, latest:fast for haiku" },
      ]);
      assert.deepEqual(up.targets.ml, undefined, "and it is not a target in the table");
      const text = (await run(["status"])).out;
      assert.match(
        text,
        new RegExp(
          // A helper that answers says nothing more; only an unreachable one is marked.
          `helper\\s+ml\\s+local \\(this machine\\) at ${vllm.url}: qwen3 as sonnet \\(32768 tokens, no tools\\) and below\\n`,
          "u",
        ),
      );
      assert.match(
        text,
        /Z\.ai GLM: latest for sonnet, latest:fast for haiku\s*\n/u,
        "a Z.ai profile has no reach to ask",
      );
    } finally {
      await vllm.close();
    }
    const down = JSON.parse((await run(["status"], { json: true })).out);
    assert.equal(down.alternates[0].up, false);
    assert.equal(down.alternates[1].up, null);
    assert.match((await run(["status"])).out, /and below\s+unreachable\n/u);
  });

  it("asks each registered server whether it is up, once, at its /v1/models", async () => {
    const vllm = await fakeVllm({ tools: false });
    await putRegistered(
      {
        name: "ml",
        provider: "vllm",
        url: vllm.url,
        model: { id: "qwen3", contextWindow: 32_768, tools: false },
        equivalent: "sonnet",
      },
      env,
    );
    try {
      await run(["status"], { json: true });
      assert.deepEqual(
        vllm.seen.map((one) => one.url),
        ["/v1/models"],
        "the model list, and no tool probe",
      );
    } finally {
      await vllm.close();
    }
  });

  it("says how to add a server when there are none", async () => {
    const { err, out } = await run(["status"]);
    assert.match(out + err, /helper\s+none yet\s+→ zclaude account add <name> --provider vllm --url <url>/u);
    assert.doesNotMatch(out + err, /router endpoint/u);
  });

  it("calls the session target 'your accounts (balanced)' when the table is balanced", async () => {
    await writeFile(routerConfigPath(env), JSON.stringify({ ...DEFAULT_ROUTER_CONFIG, anthropic: "balanced" }), "utf8");
    const body = JSON.parse((await run(["status"], { json: true })).out);
    assert.equal(body.anthropic, "balanced");
    assert.deepEqual(body.routes.opus.to, ["your accounts (balanced)"]);
    assert.deepEqual(body.routes.sonnet.to, ["alternates", "your accounts (balanced)"]);
    await rm(routerConfigPath(env));
    const sticky = JSON.parse((await run(["status"], { json: true })).out);
    assert.deepEqual(sticky.routes.opus.to, ["own login"]);
  });
});

describe("zclaude router status: what is in use", () => {
  const NOW = Date.now();
  const SECOND = 1000;
  const view = {
    windowMs: 300_000,
    accounts: [
      { session: "work", account: "work", klass: "opus", at: NOW - 5 * SECOND },
      { session: "full", account: "spare", klass: "opus", at: NOW - 60 * SECOND },
      { session: null, account: "solo", klass: "sonnet", at: NOW - 89 * SECOND },
    ],
    models: [
      { klass: "haiku", via: "ml", model: "qwen3", at: NOW - 2 * SECOND },
      { klass: "sonnet", via: "glm", model: null, at: NOW - 3 * SECOND },
    ],
  };
  // A line carries colour codes unless the environment says not to. The
  // status output is painted through the real process environment, so this
  // says so for the whole suite rather than only for what `run` passes.
  const colourBefore = process.env.NO_COLOR;
  process.env.NO_COLOR = "1";
  const plain = (text) => text;
  after(() => {
    if (colourBefore === undefined) delete process.env.NO_COLOR;
    else process.env.NO_COLOR = colourBefore;
  });

  it("says, per session, which account answers it, and whether it moved; then which alternate answers each class", () => {
    assert.deepEqual(servingLines(view, NOW).map(plain), [
      "work's sessions on work, opus 5 s ago",
      "full's sessions on spare (moved off full), opus 60 s ago",
      "sessions on solo, sonnet 89 s ago",
      "haiku work on ml (qwen3), 2 s ago",
      "sonnet work on glm (?), 3 s ago",
    ]);
    const later = servingLines({ ...view, accounts: view.accounts.slice(0, 1) }, NOW + 10 * 60 * SECOND);
    assert.equal(plain(later[0]), "work's sessions on work, opus 10 min ago");
  });

  it("says nothing answered when the view is empty, naming the window", () => {
    const lines = servingLines({ windowMs: 300_000, accounts: [], models: [] }, NOW).map(plain);
    assert.deepEqual(lines, ["nothing answered in the last 5 min"]);
    assert.deepEqual(servingLines({ windowMs: 60_000, accounts: [], models: [] }, NOW).map(plain), [
      "nothing answered in the last 1 min",
    ]);
  });

  it("reads the view from the shared ledger, and prints it as the in-use lines", async () => {
    const row = (over) => ({
      at: Date.now(),
      klass: "opus",
      target: "session",
      via: "own login",
      status: 200,
      ms: 5,
      ...over,
    });
    await appendLedgerEntry(row({ kind: "session", session: "work", account: "work" }), { env });
    await appendLedgerEntry(row({ kind: "session", session: "full", account: "full" }), { env });
    await appendLedgerEntry(row({ kind: "anthropic", session: "full", account: "spare", via: "spare" }), { env });
    await appendLedgerEntry(
      row({
        kind: "endpoint",
        session: "work",
        account: null,
        via: "ml",
        klass: "haiku",
        target: "alternates",
        model: "qwen3",
      }),
      { env },
    );
    await appendLedgerEntry(row({ kind: "session", session: "gone", account: "gone", status: 429 }), { env });

    const { out, err } = await run(["status"], { json: true });
    assert.equal(err, "");
    const body = JSON.parse(out);
    assert.equal(body.serving.windowMs, 300_000);
    assert.deepEqual(
      body.serving.accounts.map((one) => [one.session, one.account, one.klass]),
      [
        ["work", "work", "opus"],
        ["full", "spare", "opus"],
      ],
      "the latest answer per session, a refusal never counted",
    );
    assert.deepEqual(
      body.serving.models.map((one) => [one.klass, one.via, one.model]),
      [["haiku", "ml", "qwen3"]],
    );
    assert.ok(body.serving.accounts.every((one) => Math.abs(Date.now() - one.at) < 5000));

    const text = plain((await run(["status"])).out);
    assert.match(text, /lately\s+work's sessions on work, opus \d+ s ago\n/u);
    assert.match(text, /^ {11}full's sessions on spare \(moved off full\), opus \d+ s ago\n/mu);
    assert.match(text, /^ {11}haiku work on ml \(qwen3\), \d+ s ago\n/mu);
    assert.doesNotMatch(text, /gone|full's sessions on full,/u);
  });

  it("says so in the status when nothing has answered in the window", async () => {
    const text = plain((await run(["status"])).out);
    assert.match(text, /lately\s+nothing answered in the last 5 min\n/u);
  });
});

describe("zclaude router route", () => {
  it("prints a class's chain when given no targets", async () => {
    const { out } = await run(["route", "sonnet"]);
    assert.match(out, /sonnet/u);
    assert.match(out, /alternates then own login/u);
  });

  it("refuses a class it does not route, and changes nothing", async () => {
    await assert.rejects(run(["route", "gpt", "any"]), /is not a class zclaude routes/u);
    assert.equal((await loadRouterConfig({ env })).exists, false);
  });

  it("refuses when no class is named", async () => {
    await assert.rejects(run(["route"]), /Which class of model/u);
  });

  it("refuses a target that does not exist, and writes nothing", async () => {
    await assert.rejects(run(["route", "sonnet", "glm"]), /route table was not changed/u);
    assert.equal((await loadRouterConfig({ env })).exists, false);
  });

  it("writes a chain, and the file keeps its explanation", async () => {
    await run(["config"], { init: true });
    const { code } = await run(["route", "haiku", "alternates"]);
    assert.equal(code, 0);
    const written = JSON.parse(await readFile(routerConfigPath(env), "utf8"));
    assert.deepEqual(written.routes.haiku.to, ["alternates"]);
    // `_readme` is what makes this file editable by hand, so a write must not
    // quietly drop it.
    assert.ok(Array.isArray(written._readme));
    assert.deepEqual(written.routes.sonnet.to, DEFAULT_ROUTER_CONFIG.routes.sonnet.to);
  });
});

describe("zclaude router on", () => {
  it("asks consent: without --yes and without a terminal it refuses, writes nothing and starts nothing", async () => {
    await assert.rejects(run(["on"]), (error) => /not turned on/u.test(error.message) && /--yes/u.test(error.hint));
    assert.equal((await loadRouterConfig({ env })).config.enabled, false, "nothing was turned on");
    assert.deepEqual(await serviceCalls(), [], "the service manager was never asked");
    await assert.rejects(stat(agentPath(env)));
    await assert.rejects(stat(unitPath(env)));
  });

  it("is sticky by default and shows the passthrough risk, not the balancing one", async () => {
    await assert.rejects(run(["on"]), (error) => {
      assert.ok(error.err.includes(PASSTHROUGH_RISK[0]));
      assert.ok(!error.err.includes(ROUTER_RISK[0]));
      return true;
    });
  });

  it("--balanced shows the stronger risk text, and still needs --yes", async () => {
    await assert.rejects(run(["on"], { balanced: true }), (error) => {
      assert.ok(error.err.includes(ROUTER_RISK[0]), "the credentials are named");
      assert.ok(error.err.includes(TERMS_URL));
      assert.ok(!error.err.includes(PASSTHROUGH_RISK[0]));
      return true;
    });
    assert.equal((await loadRouterConfig({ env })).config.enabled, false);
  });

  it("with --yes turns routing on sticky, installs the service and adopts the router that answers", async () => {
    const fake = await fakeRouter();
    try {
      const { code, err } = await run(["on"], { yes: true });
      assert.equal(code, 0);
      assert.match(err, /Routing is on, sticky/u);
      const { config } = await loadRouterConfig({ env });
      assert.equal(config.enabled, true);
      assert.equal(config.anthropic, "sticky");
      const calls = await serviceCalls();
      if (process.platform === "darwin") {
        assert.ok(
          calls.some((line) => /^launchctl (bootstrap|load)/u.test(line)),
          calls.join("|"),
        );
        assert.match(await readFile(agentPath(env), "utf8"), /com\.zclaude\.router/u);
      } else if (process.platform === "linux") {
        assert.ok(
          calls.some((line) => line.startsWith("systemctl --user enable --now zclaude-router")),
          calls.join("|"),
        );
        assert.match(await readFile(unitPath(env), "utf8"), /router serve/u);
      }
    } finally {
      await fake.close();
    }
  });

  it("--balanced records the balanced mode", async () => {
    const fake = await fakeRouter();
    try {
      const { err } = await run(["on"], { yes: true, balanced: true });
      assert.match(err, /Routing is on, balanced/u);
      assert.equal((await loadRouterConfig({ env })).config.anthropic, "balanced");
    } finally {
      await fake.close();
    }
  });

  it("says so when the installed service is not answering, and still leaves routing on", async () => {
    const { err } = await run(["on"], { yes: true });
    // The stub manager "starts" nothing, so no router ever records itself.
    assert.match(err, /not answering yet/u);
    assert.equal((await loadRouterConfig({ env })).config.enabled, true);
  });

  it("refuses to turn on over a table naming a profile that is gone", async () => {
    // The loader drops a route whose *target* vanished, with a warning, so it
    // never reaches here. A target naming a profile that was removed does
    // reach here, and turning routing on over it would surface as a 503 inside
    // somebody's next session instead of as a message now.
    await putRegistered({ name: "kept", provider: "anthropic", dir: join(home, "kept") }, env);
    await writeFile(
      routerConfigPath(env),
      JSON.stringify({
        version: 2,
        targets: { any: { kind: "anthropic", profile: "auto" }, gone: { kind: "anthropic", profile: "removed" } },
        routes: { sonnet: { to: ["gone"] }, unknown: { to: ["any"] } },
      }),
      "utf8",
    );
    await assert.rejects(run(["on"], { yes: true }), /route table has problems/u);
    assert.equal((await loadRouterConfig({ env })).config.enabled, false);
    assert.deepEqual(await serviceCalls(), []);
    await removeRegistered("kept", env);
  });

  it("names Anthropic's own terms in both warnings, by link", () => {
    assert.equal(TERMS_URL, "https://code.claude.com/docs/en/legal-and-compliance");
    for (const risk of [ROUTER_RISK, PASSTHROUGH_RISK]) assert.ok(risk.some((line) => line.includes(TERMS_URL)));
    assert.ok(ROUTER_RISK.some((line) => /intermediate Claude\.ai credentials/u.test(line)));
  });

  it("acceptRisk says the risk and returns on --yes, and refuses a script otherwise", async () => {
    const originalErr = process.stderr.write.bind(process.stderr);
    const printed = [];
    process.stderr.write = (chunk) => {
      printed.push(String(chunk));
      return true;
    };
    try {
      await acceptRisk({ options: { yes: true }, interactive: false, balanced: true });
      await acceptRisk({ options: { yes: true }, interactive: false, balanced: false });
      await assert.rejects(acceptRisk({ options: {}, interactive: false }), /not turned on/u);
    } finally {
      process.stderr.write = originalErr;
    }
    const text = printed.join("");
    assert.ok(text.includes(ROUTER_RISK[0]) && text.includes(PASSTHROUGH_RISK[0]));
  });

  it("routesAnthropic is false for the default table (own login, alternates) and a Z.ai-only one, true when a profile's login is routed", async () => {
    assert.equal(routesAnthropic((await loadRouterConfig({ env })).config), false);
    await run(["route", "opus", "any"]);
    assert.equal(routesAnthropic((await loadRouterConfig({ env })).config), true);
    const glmOnly = Object.fromEntries(ROUTE_CLASSES.map((klass) => [klass, { to: ["glm"] }]));
    await writeFile(
      routerConfigPath(env),
      JSON.stringify({
        version: 2,
        targets: { glm: { kind: "zai", model: "latest" } },
        routes: glmOnly,
      }),
      "utf8",
    );
    assert.equal(routesAnthropic((await loadRouterConfig({ env })).config), false);
  });
});

describe("zclaude router off", () => {
  it("turns routing off, leaves the service to drain and touches no service manager", async () => {
    const fake = await fakeRouter();
    try {
      await run(["on"], { yes: true });
      const before = await serviceCalls();
      const { err } = await run(["off"]);
      assert.match(err, /Routing is off/u);
      assert.match(err, /next turn boundary/u);
      assert.equal((await loadRouterConfig({ env })).config.enabled, false);
      assert.deepEqual(await serviceCalls(), before, "off asked the service manager for nothing");
      assert.ok(await stat(routerStatePath(env)), "the router is left to drain, not killed");
    } finally {
      await fake.close();
    }
  });
});

describe("zclaude router off and the account sessions start on", () => {
  it("settles `auto` to the account the newest session started on", async () => {
    for (const name of ["work", "home"])
      await putRegistered({ name, provider: "anthropic", dir: join(home, name) }, env);
    await setActive("auto", env);
    await recordSession({ profile: "work", account: "w", pid: 1, configDir: "", cwd: home }, { env, now: 1000 });
    await recordSession({ profile: "home", account: "h", pid: 2, configDir: "", cwd: home }, { env, now: 2000 });
    try {
      const { err } = await run(["off"]);
      assert.equal((await readAccounts(env)).active, "home");
      assert.match(err, /start on home without the router/u);
    } finally {
      await rm(join(home, "sessions"), { recursive: true, force: true });
      await rm(join(home, "accounts.json"), { force: true });
    }
  });

  it("leaves an account someone chose where it is", async () => {
    await putRegistered({ name: "work", provider: "anthropic", dir: join(home, "work") }, env);
    await setActive("work", env);
    try {
      await run(["off"]);
      assert.equal((await readAccounts(env)).active, "work");
    } finally {
      await rm(join(home, "accounts.json"), { force: true });
    }
  });
});

describe("zclaude router serve", () => {
  /** Wait for the router's state file, which serve writes once it listens. */
  async function listening() {
    for (let tries = 0; tries < 200; tries += 1) {
      const text = await readFile(routerStatePath(env), "utf8").catch(() => null);
      if (text) return JSON.parse(text);
      await sleep(20);
    }
    throw new Error("serve never recorded itself");
  }

  /**
   * Run `router serve` with its one-minute idle check and the clock under the
   * test's control (node:test's mock timers are not available on Node 20).
   */
  async function serving(body) {
    const realInterval = setInterval;
    const realNow = Date.now;
    let offset = 0;
    let check = null;
    mock.method(globalThis, "setInterval", (callback, ms, ...rest) => {
      if (ms !== 60_000) return realInterval(callback, ms, ...rest);
      check = callback;
      return { unref() {} };
    });
    mock.method(Date, "now", () => realNow() + offset);
    try {
      const done = cmdRouterGroup({ options: { args: ["serve"], port: 0 }, env });
      await listening();
      await body({
        done,
        pass: async (ms) => {
          offset += ms;
          await check();
        },
      });
    } finally {
      mock.restoreAll();
      await rm(routerStatePath(env), { force: true });
    }
  }

  const present = () => stat(routerStatePath(env)).catch(() => null);

  it("exits cleanly when routing is off and nothing has been served for ten minutes", async () => {
    await serving(async ({ done, pass }) => {
      await pass(60_000);
      assert.ok(await present(), "idle for a minute is not idle for ten");
      await pass(11 * 60_000);
      assert.equal(await done, 0, "serve resolves with exit code 0 so the service manager leaves it down");
      // `until` resolves when the socket closes; the state file goes a moment later.
      for (let tries = 0; tries < 100 && (await present()); tries += 1) await sleep(20);
      assert.equal(await present(), null, "the state file went with it");
    });
  });

  it("keeps serving while routing is on, however long it has been idle", async () => {
    await writeFile(routerConfigPath(env), JSON.stringify({ ...DEFAULT_ROUTER_CONFIG, enabled: true }), "utf8");
    await serving(async ({ done, pass }) => {
      await pass(30 * 60_000);
      assert.ok(await present(), "still serving");
      // Turning routing off is what lets it go.
      await writeFile(routerConfigPath(env), JSON.stringify({ ...DEFAULT_ROUTER_CONFIG, enabled: false }), "utf8");
      await pass(60_000);
      assert.equal(await done, 0);
    });
  });
});

describe("zclaude router config", () => {
  it("prints where the table lives and the table in effect, marked when it is only the defaults", async () => {
    const { out } = await run(["config"]);
    const [where, ...table] = out.trim().split("\n");
    assert.equal(where, `${routerConfigPath(env)}  (defaults; not written yet)`);
    assert.deepEqual(JSON.parse(table.join("\n")), (await loadRouterConfig({ env })).config);
    const written = await run(["config"], { json: true });
    const body = JSON.parse(written.out);
    assert.equal(body.path, routerConfigPath(env));
    assert.equal(body.exists, false);
  });

  it("--init writes the defaults once, and leaves an existing file alone", async () => {
    const first = await run(["config"], { init: true });
    assert.equal(first.code, 0);
    await run(["route", "opus", "session"]);
    await run(["config"], { init: true });
    const kept = JSON.parse(await readFile(routerConfigPath(env), "utf8"));
    assert.deepEqual(kept.routes.opus.to, ["session"]);
    assert.equal((await run(["config"])).out.split("\n", 1)[0], routerConfigPath(env));
  });

  it("takes no subcommand: show, path and init as words are refused", async () => {
    for (const word of ["show", "path", "init", "reticulate"])
      await assert.rejects(run(["config", word]), /takes no subcommand/u);
  });
});

describe("a server of your own is a profile, not a router command", () => {
  it("`router endpoint` is gone: it refuses, names what is left, and writes nothing", async () => {
    await assert.rejects(run(["endpoint", "add", "ml"], { url: "http://127.0.0.1:1" }), (error) => {
      assert.match(error.message, /`zclaude router endpoint` is not a command/u);
      assert.ok(!error.hint.includes("endpoint"), error.hint);
      return true;
    });
    await assert.rejects(run(["endpoint", "list"]), /is not a command/u);
    await assert.rejects(run(["endpoint", "remove", "ml"]), /is not a command/u);
    assert.equal((await loadRouterConfig({ env })).exists, false, "the table was never written");
    assert.deepEqual(JSON.parse((await run(["status"], { json: true })).out).alternates, []);
  });

  it("the help of `router on` points at `account add`", async () => {
    const fake = await fakeRouter();
    try {
      const { err } = await run(["on"], { yes: true });
      assert.match(err, /`zclaude account add <name> --provider vllm` adds a server of your own/u);
      assert.doesNotMatch(err, /router endpoint/u);
    } finally {
      await fake.close();
    }
  });
});

describe("zclaude router log", () => {
  const entry = (over) => ({
    at: Date.now(),
    klass: "opus",
    target: "session",
    model: "claude-opus-5-5",
    status: 200,
    ms: 1200,
    usage: { input: 10, output: 5, cacheRead: 100 },
    ...over,
  });

  it("says so plainly when nothing was routed", async () => {
    assert.match((await run(["log"])).err, /Nothing routed yet/u);
    assert.match((await run(["log"], { summary: true })).out, /Nothing routed yet/u);
  });

  it("reads the one shared file, newest first, limited by --number", async () => {
    await appendLedgerEntry(entry({ klass: "opus" }), { env });
    await appendLedgerEntry(entry({ klass: "sonnet", target: "ml", model: "qwen3" }), { env });
    await appendLedgerEntry(entry({ klass: "haiku", target: "ml", model: "qwen3", status: 502, error: "boom" }), {
      env,
    });
    const all = JSON.parse((await run(["log"], { json: true })).out);
    assert.deepEqual(
      all.map((one) => one.klass),
      ["haiku", "sonnet", "opus"],
    );
    const two = JSON.parse((await run(["log"], { json: true, number: 2 })).out);
    assert.equal(two.length, 2);
    const text = await run(["log"]);
    assert.match(text.out, /502/u);
    assert.match(text.out, /\+100c/u);
    assert.match(text.err, /boom/u);
  });

  it("--summary adds the whole file up by class, answering target and model", async () => {
    for (let count = 0; count < 3; count += 1) await appendLedgerEntry(entry({}), { env });
    await appendLedgerEntry(entry({ klass: "sonnet", target: "ml", model: "qwen3", status: 500, attempts: 2 }), {
      env,
    });
    const summary = JSON.parse((await run(["log"], { json: true, summary: true, number: 1 })).out);
    assert.equal(summary.requests, 4, "--number does not cut a summary short");
    assert.equal(summary.failed, 1);
    assert.deepEqual(
      summary.answeredBy.toSorted((a, b) => a.localeCompare(b)),
      ["ml", "session"],
    );
    const opus = summary.rows.find((row) => row.klass === "opus");
    assert.equal(opus.requests, 3);
    assert.equal(opus.cacheRead, 300);
    assert.equal(summary.rows.find((row) => row.klass === "sonnet").moved, 1);
    const text = (await run(["log"], { summary: true })).out;
    assert.match(text, /4 requests, answered by session, ml; 1 failed/u);
    assert.match(text, /opus\s+session\s+claude-opus-5-5\s+3×/u);
  });
});

describe("the group itself", () => {
  it("refuses a subcommand it does not have, and names the ones it does", async () => {
    await assert.rejects(run(["teleport"]), /is not a command/u);
  });

  it("exports exactly the subcommands the help and README document", () => {
    assert.deepEqual(
      [...ROUTER_SUBCOMMANDS].toSorted((a, b) => a.localeCompare(b)),
      ["config", "log", "models", "off", "on", "open", "route", "status"],
    );
  });

  it("names those and only those when a word is not one, and the removed words are not ones either", async () => {
    await assert.rejects(run(["teleport"]), (error) => {
      assert.equal(error.hint, `One of: ${ROUTER_SUBCOMMANDS.join(", ")}.`);
      return true;
    });
    for (const gone of ["routes", "stop"])
      await assert.rejects(run([gone]), (error) => {
        assert.match(error.message, /is not a command/u);
        assert.ok(!error.hint.includes(gone), error.hint);
        return true;
      });
  });
});
