// `zclaude router` from the outside: what it prints, what it writes, and what
// it refuses.
//
// Everything runs against a temporary ZCLAUDE_HOME and HOME, so no test here
// can reach a real route table, a real profile or a real Keychain. The service
// manager is never reached either: PATH holds only stub `launchctl` and
// `systemctl` scripts that log their arguments, and `execFile` resolves
// commands through the env it is given. Endpoints are fake servers on
// 127.0.0.1.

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
} from "../src/router-commands.js";
import { agentPath, unitPath } from "../src/router/daemon.js";
import { DEFAULT_ROUTER_CONFIG, ROUTE_CLASSES, loadRouterConfig, routerConfigPath } from "../src/router/config.js";
import { appendLedgerEntry } from "../src/router/ledger-file.js";
import { routerStatePath } from "../src/router/service.js";
import { putRegistered, removeRegistered } from "../src/profiles/registry.js";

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
});

/** What the stub service managers were asked, one line per call. */
async function serviceCalls() {
  return (await readFile(stubLog, "utf8").catch(() => "")).split("\n").filter(Boolean);
}

/** Run one subcommand and collect everything it printed, on both streams. */
async function run(args, options = {}, deps = {}) {
  const written = [];
  const errors = [];
  const original = process.stdout.write.bind(process.stdout);
  const originalErr = process.stderr.write.bind(process.stderr);
  process.stdout.write = (chunk) => {
    written.push(String(chunk));
    return true;
  };
  process.stderr.write = (chunk) => {
    errors.push(String(chunk));
    return true;
  };
  try {
    const code = await cmdRouterGroup({ options: { args, ...options }, env }, deps);
    return { code, out: written.join(""), err: errors.join("") };
  } catch (error) {
    error.err = errors.join("");
    throw error;
  } finally {
    process.stdout.write = original;
    process.stderr.write = originalErr;
  }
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
    assert.match(out, /routing\s+off/u);
    assert.match(out, /sticky/u);
    assert.match(out, /nothing shared is running/u);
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

  it("lists an endpoint as an alternate, reachable or not", async () => {
    const vllm = await fakeVllm({ tools: true });
    await run(["endpoint", "add", "ml"], { url: vllm.url });
    try {
      const up = JSON.parse((await run(["status"], { json: true })).out);
      assert.equal(up.alternates[0].name, "ml");
      assert.equal(up.alternates[0].up, true);
      assert.match(up.alternates[0].detail, /qwen3 at http:\/\/127\.0\.0\.1:\d+, 32768 tokens, tools/u);
    } finally {
      await vllm.close();
    }
    const down = JSON.parse((await run(["status"], { json: true })).out);
    assert.equal(down.alternates[0].up, false);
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
    await run(["config", "init"]);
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
  it("prints the path", async () => {
    const { out } = await run(["config", "path"]);
    assert.equal(out.trim(), routerConfigPath(env));
  });

  it("writes the defaults once, and leaves an existing file alone", async () => {
    const first = await run(["config", "init"]);
    assert.equal(first.code, 0);
    await run(["route", "opus", "session"]);
    await run(["config", "init"]);
    const kept = JSON.parse(await readFile(routerConfigPath(env), "utf8"));
    assert.deepEqual(kept.routes.opus.to, ["session"]);
  });

  it("refuses an action it does not have", async () => {
    await assert.rejects(run(["config", "reticulate"]), /is not a command/u);
  });
});

describe("zclaude router endpoint", () => {
  it("add records tools:false when the server answers the tool probe with vLLM's auto-tool-choice 400", async () => {
    const vllm = await fakeVllm({ tools: false });
    try {
      const { err } = await run(["endpoint", "add", "ml"], { url: `${vllm.url}/` });
      const { config } = await loadRouterConfig({ env });
      assert.deepEqual(config.targets.ml, {
        kind: "endpoint",
        url: vllm.url,
        model: "qwen3",
        contextWindow: 32_768,
        tools: false,
        classes: ["sonnet", "haiku"],
      });
      assert.match(err, /enable-auto-tool-choice/u);
      assert.ok(
        vllm.seen.some((one) => one.url === "/v1/messages"),
        "the tool probe was sent",
      );
    } finally {
      await vllm.close();
    }
  });

  it("add records tools:true when the server answers the probe with a tool_use block", async () => {
    const vllm = await fakeVllm({ tools: true });
    try {
      await run(["endpoint", "add", "ml"], { url: vllm.url, model: "qwen3" });
      assert.equal((await loadRouterConfig({ env })).config.targets.ml.tools, true);
      const probe = JSON.parse(vllm.seen.find((one) => one.url === "/v1/messages").body);
      assert.equal(probe.model, "qwen3");
      assert.equal(probe.tools.length, 1);
    } finally {
      await vllm.close();
    }
  });

  it("add refuses a missing or non-http url, a bad name, a name already taken and a model it does not serve", async () => {
    await assert.rejects(run(["endpoint", "add", "ml"]), /needs --url/u);
    await assert.rejects(run(["endpoint", "add", "ml"], { url: "ml.lan:8000" }), /needs --url/u);
    await assert.rejects(run(["endpoint", "add", "bad name"], { url: "http://x" }), /needs a name/u);
    await assert.rejects(run(["endpoint", "add", "session"], { url: "http://x" }), /already a target/u);
    const vllm = await fakeVllm({ tools: true });
    try {
      await assert.rejects(
        run(["endpoint", "add", "ml"], { url: vllm.url, model: "other" }),
        /does not serve "other"/u,
      );
      assert.equal((await loadRouterConfig({ env })).config.targets.ml, undefined, "nothing was recorded");
    } finally {
      await vllm.close();
    }
  });

  it("add asks for --model when the server serves several", async () => {
    const vllm = await fakeVllm({
      tools: true,
      models: [
        { id: "a", max_model_len: 1000 },
        { id: "b", max_model_len: 2000 },
      ],
    });
    try {
      await assert.rejects(run(["endpoint", "add", "ml"], { url: vllm.url }), /name one with --model/u);
      await run(["endpoint", "add", "ml"], { url: vllm.url, model: "b" });
      assert.equal((await loadRouterConfig({ env })).config.targets.ml.contextWindow, 2000);
    } finally {
      await vllm.close();
    }
  });

  it("list prints each endpoint, as text and as JSON, and says so when there are none", async () => {
    assert.match((await run(["endpoint", "list"])).err, /No endpoints/u);
    const vllm = await fakeVllm({ tools: true });
    try {
      await run(["endpoint", "add", "ml"], { url: vllm.url });
      const text = (await run(["endpoint"])).out;
      assert.match(
        text,
        /^ml\s+http:\/\/127\.0\.0\.1:\d+\s+qwen3\s+32768 tokens\s+parses tool calls\s+for sonnet, haiku/mu,
      );
      const json = JSON.parse((await run(["endpoint", "list"], { json: true })).out);
      assert.equal(json.ml.model, "qwen3");
    } finally {
      await vllm.close();
    }
  });

  it("probe asks again and keeps the classes the owner set; it refuses a name that is not an endpoint", async () => {
    const vllm = await fakeVllm({ tools: false });
    try {
      await run(["endpoint", "add", "ml"], { url: vllm.url });
      const { config } = await loadRouterConfig({ env });
      await writeFile(
        routerConfigPath(env),
        JSON.stringify({ ...config, targets: { ...config.targets, ml: { ...config.targets.ml, classes: ["haiku"] } } }),
        "utf8",
      );
      await run(["endpoint", "probe", "ml"]);
      const after = (await loadRouterConfig({ env })).config.targets.ml;
      assert.deepEqual(after.classes, ["haiku"]);
      assert.equal(after.tools, false);
      await assert.rejects(run(["endpoint", "probe", "session"]), /no endpoint called "session"/u);
    } finally {
      await vllm.close();
    }
  });

  it("remove deletes only an endpoint", async () => {
    const vllm = await fakeVllm({ tools: true });
    try {
      await run(["endpoint", "add", "ml"], { url: vllm.url });
      await run(["endpoint", "remove", "ml"]);
      assert.equal((await loadRouterConfig({ env })).config.targets.ml, undefined);
      await assert.rejects(run(["endpoint", "remove", "ml"]), /no endpoint called "ml"/u);
      await assert.rejects(run(["endpoint", "remove", "session"]), /no endpoint called "session"/u);
      await assert.rejects(run(["endpoint", "frobnicate", "ml"]), /takes add, list, remove or probe/u);
    } finally {
      await vllm.close();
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
    const sorted = [...ROUTER_SUBCOMMANDS].toSorted((a, b) => a.localeCompare(b));
    assert.deepEqual(sorted, [
      "config",
      "endpoint",
      "log",
      "models",
      "off",
      "on",
      "open",
      "route",
      "routes",
      "serve",
      "status",
      "stop",
    ]);
  });
});
