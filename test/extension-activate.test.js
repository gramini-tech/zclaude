// The real extension, activated in a hand-written `vscode`, against a scratch Rust daemon.
//
// Nothing is faked below the extension: every read and write is an HTTP call to rust/target/debug/cdeck
// (skipped, with a reason, until it is built), which runs with HOME and CDECK_HOME under a fresh
// directory in the repo's tmp/, and every refresh after the first comes from api/events. The scratch
// home is seeded through the daemon's own API (a profile added, a sign-in begun and finished), bar the
// two files Claude Code writes at a sign-in and the usage cache, which Anthropic's answer writes; those
// are written here, as the test world. Nothing reaches the real ~/.cdeck, ~/.claude, the Keychain,
// the daemon on 127.0.0.1:34317 or the editor.
//
//   node --test test/extension-activate.test.js

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import Module, { createRequire } from "node:module";
import { dirname, join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { after, before, describe, it } from "node:test";

const require = createRequire(import.meta.url);
const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const binary = join(root, "rust", "target", "debug", "cdeck");
const scratchDir = join(root, "tmp");
const REAL_DAEMON_PORT = 34_317;
/** No refresh should take longer than this from the event that caused it. */
const WITHIN_MS = 1000;
const HOUR = 3_600_000;
const DAY = 24 * HOUR;

/** The scratch accounts: a five-hour window running, a weekly budget only, and nothing running. */
const ACCOUNTS = [
  {
    name: "work",
    uuid: "aaaa1111",
    tier: "default_claude_pro",
    fiveHour: { pct: 40, in: 2 * HOUR },
    weekly: { pct: 50, in: 2 * DAY },
  },
  { name: "pro", uuid: "bbbb2222", tier: "default_claude_pro", fiveHour: null, weekly: { pct: 10, in: 4 * DAY } },
  { name: "spare", uuid: "cccc3333", tier: "default_claude_max_5x", fiveHour: null, weekly: null },
];
const keyOf = (one) => `${one.uuid}/org-${one.uuid}`;
const byName = (a, b) => a.localeCompare(b);

/** The usage cache as the daemon's lookup writes it, with readings fresh enough to be served as they are. */
function usageCache(now) {
  const window = (one) => (one ? { pct: one.pct, resetsAt: now + one.in } : null);
  const reading = (one) => ({
    state: "ok",
    fiveHour: window(one.fiveHour),
    weekly: window(one.weekly),
    scoped: [],
    credits: null,
    fetchedAt: now,
    detail: null,
  });
  const signedOut = {
    state: "unauthorized",
    fiveHour: null,
    weekly: null,
    scoped: [],
    credits: null,
    fetchedAt: 0,
    detail: null,
  };
  return {
    version: 2,
    accounts: Object.fromEntries([...ACCOUNTS.map((one) => [keyOf(one), reading(one)]), ["slot:claude", signedOut]]),
    backoffUntil: 0,
    buckets: {},
    claims: {},
  };
}

describe("where the extension finds cdeck", () => {
  const { findBinary } = require("../extension/src/cli.js");
  const env = { HOME: "/Users/u", CDECK_HOME: "/Users/u/.cdeck", PATH: "/usr/bin:/bin" };
  /** A binary check that records every path asked about and finds the one named. */
  const looking = (found) => {
    const tried = [];
    const access = (path, mode) => {
      tried.push(path);
      if (path !== found) throw new Error("not here");
      return mode;
    };
    return { tried, access };
  };

  it("asks the setting, then PATH, then the managed install, a link in the user's bin, Homebrew; nowhere Node did", () => {
    const { tried, access } = looking("/opt/homebrew/bin/cdeck");
    assert.equal(findBinary({ env, platform: "darwin", setting: "", access }), "/opt/homebrew/bin/cdeck");
    assert.deepEqual(tried, [
      "/usr/bin/cdeck",
      "/bin/cdeck",
      "/Users/u/.cdeck/bin/cdeck",
      "/Users/u/.local/bin/cdeck",
      "/Users/u/bin/cdeck",
      "/opt/homebrew/bin/cdeck",
    ]);
    // The search stops at the first one that runs, so `/usr/local/bin` is never asked.
    assert.equal(
      findBinary({ env, platform: "darwin", access: looking("/usr/local/bin/cdeck").access }),
      "/usr/local/bin/cdeck",
    );
  });

  it("takes the setting over everything, and finds the managed install wherever CDECK_HOME is", () => {
    const first = looking("/set/cdeck");
    assert.equal(findBinary({ env, platform: "darwin", setting: " /set/cdeck ", access: first.access }), "/set/cdeck");
    assert.deepEqual(first.tried, ["/set/cdeck"]);
    const elsewhere = looking("/elsewhere/cdeck/bin/cdeck");
    const found = findBinary({
      env: { ...env, CDECK_HOME: "/elsewhere/cdeck" },
      platform: "darwin",
      access: elsewhere.access,
    });
    assert.equal(found, "/elsewhere/cdeck/bin/cdeck");
    assert.ok(
      elsewhere.tried.every((path) => !path.includes("app") && !path.includes("node") && !path.includes("npm")),
    );
  });

  it("finds nothing when nothing is there", () => {
    assert.equal(findBinary({ env: { PATH: "" }, platform: "linux", access: looking(null).access }), null);
  });
});

describe("the extension activated against a scratch Rust daemon", { skip: skipReason() }, () => {
  const world = { log: [] };

  before(async () => {
    mkdirSync(scratchDir, { recursive: true });
    world.scratch = mkdtempSync(join(scratchDir, "extension-activate-"));
    // The daemon and then the extension see this home only: nothing of the user's is reachable.
    world.env = {
      PATH: "/usr/bin:/bin",
      HOME: world.scratch,
      CDECK_HOME: join(world.scratch, "cdeck"),
      CDECK_NO_KEYCHAIN: "1",
    };
    world.saved = Object.fromEntries(Object.keys(world.env).map((key) => [key, process.env[key]]));
    await seed(world);
    world.daemon = startDaemon(world);
    await world.daemon.start();
    assert.notEqual(world.daemon.record().port, REAL_DAEMON_PORT, "the scratch daemon never takes the real one's port");
    world.unfollow = await followFeed(world);
    // Written as the usage lookup would: an atomic replace, which the daemon's watcher reports.
    writeUsage(world, usageCache(Date.now()));
    assert.ok(
      await until(() => (world.ranking?.tiers?.T2 ?? []).length === ACCOUNTS.length),
      "the daemon ranked the accounts",
    );
  });

  after(async () => {
    world.extension?.deactivate();
    await world.unfollow?.();
    await world.daemon?.stop();
    for (const [key, value] of Object.entries(world.saved)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
    rmSync(world.scratch ?? "", { recursive: true, force: true });
    for (const line of world.log) console.log(line);
  });

  it("shows the item at once, and its first render carries every row, its numbers and its resets", async () => {
    const { vscode, recorded, account, mode } = stubVscode(world);
    Object.assign(world, { recorded, account });
    world.hover = () => account.tooltip?.value ?? "";
    const { hover } = world;
    Object.assign(process.env, world.env);
    const extension = load(vscode);
    world.manifest = require("../extension/package.json");
    extension.activate({ subscriptions: [] });
    assert.ok(account.shown, "the item is on screen before anything is asked of the daemon");
    const took = await until(() => hover().includes("</table>"));
    const first = hover();
    world.log.push(`first render: bar "${account.text}" ${took} ms after activation; hover:\n${first}`);
    assert.notEqual(took, null, "the first render shows the accounts");
    assert.ok(took < WITHIN_MS, `the first render took ${took} ms`);
    for (const word of [
      ">work</span>",
      ">pro</span>",
      ">spare</span>",
      "pro@example.test",
      ">40%&nbsp;",
      ">10%&nbsp;",
      ">2h</span>",
      "sign in, with /login in Claude Code",
    ]) {
      assert.ok(first.includes(word), `the hover carries ${word}`);
    }
    assert.match(first, />(2d|1d&nbsp;24h)<\/span>/u, "the week's reset stands beside its number");
    assert.equal(
      account.text,
      "cdeck $(error) default: signed out",
      "new sessions start on a login that is signed out",
    );
    assert.equal(account.backgroundColor?.id, "statusBarItem.errorBackground");
    const bar = require("../extension/src/bar.js");
    bar.showProblem(require("../extension/src/hover.js").PROBLEMS.failed);
    assert.equal(account.backgroundColor, undefined, "a daemon that cannot be read names no login to repair");
    await bar.refreshAll();
    assert.equal(account.backgroundColor?.id, "statusBarItem.errorBackground");
    assert.equal(mode.text, "$(gear) claude");
    assert.equal(recorded.terminals.length, 0, "reading any of it spawned no process");
    world.extension = extension;
  });

  it("re-renders within a second of a write through the API, by the event announcing it", async () => {
    const { account, recorded, hover } = world;
    const before = hover();
    world.written = performance.now();
    const reply = await call(world, "POST", "use", { name: "pro" });
    assert.equal(reply.status, 200, JSON.stringify(reply.value));
    const took = await until(() => account.text === "cdeck pro $(warning)");
    world.log.push(
      `after POST use pro: bar "${account.text}" ${Math.round(performance.now() - world.written)} ms after the write; hover:\n${hover()}`,
    );
    assert.notEqual(took, null, "the bar names the new account");
    assert.equal(account.backgroundColor, undefined, "the unused default login, never signed in, is no alarm");
    assert.ok(took < WITHIN_MS, `the re-render took ${took} ms`);
    assert.match(hover(), /codicon-check[^]*<b>pro<\/b>/u, "the hover marks the new account");
    assert.notEqual(hover(), before);
    // The write was the command line's, so the editor said nothing: the bar moved on the event alone.
    assert.deepEqual(recorded.messages, []);
  });

  it("redraws nothing when a refresh finds nothing changed, and nothing for a routed request", async () => {
    const { account } = world;
    const bar = require("../extension/src/bar.js");
    await bar.refreshAll();
    const asked = [];
    const { state } = require("../extension/src/host.js");
    const { get } = state.daemon;
    state.daemon.get = (path) => {
      asked.push(path);
      return get.call(state.daemon, path);
    };
    await bar.refresh();
    assert.deepEqual(asked, [], "a focus with nothing stale draws from memory");
    delete state.daemon.get;
    const settled = account.writes;
    await bar.refreshAll();
    await bar.refreshAll();
    assert.equal(account.writes, settled, "an unchanged refresh writes nothing (owner, 21 Dec: the bar flickered)");
    bar.refreshSoon({ kind: "request" });
    assert.equal(state.refreshTimer, null, "a routed request's announcement starts no refresh");
    bar.refreshSoon({ kind: "files" });
    assert.notEqual(state.refreshTimer, null, "a change of the files does");
    await sleep(400);
    assert.equal(account.writes, settled, "and redraws nothing when the files hold what the bar shows");
  });

  it("shows new numbers within a second of the daemon announcing a new ranking", async () => {
    const { hover } = world;
    // A five-hour window opens on the reserve an hour out: it lapses first, so it goes to the front.
    const now = Date.now();
    const cache = usageCache(now);
    cache.accounts[keyOf(ACCOUNTS[2])].fiveHour = { pct: 20, resetsAt: now + HOUR };
    const announced = { at: null };
    world.onRanking = (event) => {
      if (event.tiers.T2[0]?.name === "spare") announced.at ??= performance.now();
    };
    const written = performance.now();
    writeUsage(world, cache);
    assert.ok(await until(() => announced.at !== null), "the daemon announced the new ranking");
    const took = await until(() => />20%&nbsp;[^]*?>(1h|60m|59m)<\/span>/u.test(hover()));
    world.log.push(
      `after the ranking changed: announced ${Math.round(announced.at - written)} ms after the file was written; ` +
        `hover ${took} ms after the announcement`,
    );
    assert.notEqual(took, null, "the hover shows the window and when it resets");
    assert.ok(took < WITHIN_MS, `the re-render took ${took} ms`);
  });

  it("re-renders on any event the daemon sends, a state file written outside the API included", async () => {
    const { account } = world;
    // accounts.json is the daemon's own state file, written here behind its back: it announces that as
    // `{"kind": "files"}`, with no payload, and the extension re-reads everything as for any other event.
    const written = performance.now();
    const heard = { at: null };
    world.onEvent = (event, at) => {
      if (event.kind === "files") heard.at ??= at;
    };
    const since = new Date().toISOString();
    writeFileSync(join(world.env.CDECK_HOME, "accounts.json"), JSON.stringify({ active: "spare", since, pins: {} }));
    assert.ok(await until(() => heard.at !== null), "the daemon announced the file");
    const took = await until(() => account.text === "cdeck spare $(warning)");
    world.log.push(
      `after accounts.json was written outside the API: announced ${Math.round(heard.at - written)} ms after the write; bar "${account.text}" ${took} ms after the announcement`,
    );
    assert.notEqual(took, null, "the bar names the account the file names (GET use says what the file says)");
    assert.ok(took < WITHIN_MS, `the re-render took ${took} ms`);
  });

  it("sets a profile's roles and the routing mode from the editor, and the hover follows on the daemon's event", async () => {
    const { recorded, hover } = world;
    recorded.answer = (choices) => choices.filter((one) => ["researcher", "coding"].includes(one.label));
    await recorded.commands.get("cdeck.setRoles")("pro");
    const roles = await call(world, "GET", "roles");
    assert.equal(roles.status, 200, JSON.stringify(roles.value));
    const pro = roles.value.profiles.find((one) => one.name === "pro");
    assert.deepEqual(pro.roles, ["researcher", "coding"], "the daemon holds what the editor sent");
    assert.equal(roles.value.inUse, true);
    const took = await until(
      () => hover().includes("researcher, coding") && hover().includes("Roles are in use, balance"),
    );
    assert.notEqual(took, null, "the hover shows the roles and the mode");
    assert.ok(took < WITHIN_MS, `the re-render took ${took} ms`);

    recorded.answer = (choices) => choices.find((one) => one.mode === "failover");
    await recorded.commands.get("cdeck.rolesMode")();
    assert.equal((await call(world, "GET", "roles")).value.mode, "failover");
    assert.notEqual(await until(() => hover().includes("Roles are in use, failover")), null);

    // A refusal is the daemon's own words, said by the editor, and nothing changed.
    recorded.answer = () => [{ label: "master" }];
    const before = recorded.errors.length;
    await recorded.commands.get("cdeck.setRoles")("ghost");
    assert.equal(recorded.errors.length, before + 1);
    assert.match(recorded.errors.at(-1), /Could not set the roles of ghost: There is no profile named "ghost"/u);
    recorded.answer = null;
    world.log.push(`roles round trip: pro holds ${pro.roles.join(", ")}, mode now failover`);
  });

  it("opens the console in an editor tab on a link the daemon minted for a frame, which opens a framed session once", async () => {
    const { recorded } = world;
    await recorded.commands.get("cdeck.openConsole")();
    const [panel] = recorded.panels;
    assert.equal(panel.options.enableScripts, true, "the frame inherits the sandbox: the console needs its scripts");
    const link = /<iframe src="([^"]+)"/u.exec(panel.webview.html)[1];
    assert.match(link, /^http:\/\/127\.0\.0\.1:\d+\/__cdeck\/app\?ticket=/u);
    assert.notEqual(new URL(link).port, String(REAL_DAEMON_PORT));
    assert.ok(
      panel.webview.html.includes(`frame-src ${new URL(link).origin};`),
      "the webview's policy lets the frame reach the daemon and nothing else",
    );

    const opened = await fetch(link, { redirect: "manual" });
    assert.equal(opened.status, 303);
    const cookies = opened.headers.getSetCookie();
    assert.equal(cookies.length, 2);
    assert.ok(
      cookies.every((cookie) => cookie.includes("SameSite=None; Secure; Partitioned")),
      "a frame is cross-site, so the cookies are partitioned ones",
    );
    const sent = cookies.map((cookie) => cookie.split(";", 1)[0]).join("; ");
    const page = await fetch(new URL("/__cdeck/app", link), { headers: { cookie: sent } });
    assert.equal(page.status, 200);
    assert.match(page.headers.get("content-security-policy"), /frame-ancestors vscode-webview:/u);
    const script = await fetch(new URL("/__cdeck/app/pages/add.js", link), { headers: { cookie: sent } });
    assert.equal(script.status, 200, "the stepper's module is served");
    assert.match(script.headers.get("content-security-policy"), /frame-ancestors 'none'/u);
    const again = await fetch(link, { redirect: "manual" });
    assert.equal(again.status, 403, "a link opens once");
    world.log.push(
      `console link ${new URL(link).origin}: framed session opened, page ${page.status}, add.js ${script.status}`,
    );
  });

  it("registered every command the manifest declares, and only those", () => {
    const { recorded, manifest } = world;
    assert.deepEqual(
      [...recorded.commands.keys()].toSorted(byName),
      manifest.contributes.commands.map((one) => one.command).toSorted(byName),
    );
  });
});

function skipReason() {
  if (existsSync(binary)) return false;
  return "rust/target/debug/cdeck is not built; run `cargo build --manifest-path rust/Cargo.toml`";
}

/** The scratch daemon's record (port and token), from its own router.json. */
function record(world) {
  const path = join(world.env.CDECK_HOME, "router", "router.json");
  try {
    return JSON.parse(readFileSync(path, "utf8"));
  } catch {
    return null;
  }
}

/** `start()` runs `cdeck router serve --port 0` and resolves with its record; `stop()` ends it. */
function startDaemon(world) {
  let child = null;
  let heard = "";
  return {
    record: () => record(world),
    async start() {
      child = spawn(binary, ["router", "serve", "--port", "0"], { env: world.env, stdio: ["ignore", "pipe", "pipe"] });
      child.stdout.on("data", (chunk) => {
        heard += chunk;
      });
      child.stderr.on("data", (chunk) => {
        heard += chunk;
      });
      for (let waited = 0; waited < 100; waited += 1) {
        const found = record(world);
        if (found?.pid === child.pid) {
          world.log.push(`scratch daemon ${child.pid} listening on 127.0.0.1:${found.port}`);
          return found;
        }
        await sleep(100);
      }
      throw new Error(`the daemon did not write its record:\n${heard}`);
    },
    async stop() {
      if (!child) return;
      const running = child;
      const gone = new Promise((resolve) => {
        running.on("exit", () => {
          resolve();
        });
      });
      running.kill("SIGTERM");
      await gone;
      child = null;
      const path = join(world.env.CDECK_HOME, "router", "router.json");
      for (let waited = 0; waited < 50 && existsSync(path); waited += 1) await sleep(100);
      world.log.push(`scratch daemon ${running.pid} stopped`);
    },
  };
}

/** One call of the daemon's API from outside the editor, as the command line or the console makes it. */
async function call(world, method, path, body) {
  const { port, token } = record(world);
  const response = await fetch(`http://127.0.0.1:${port}/__cdeck/api/${path}`, {
    method,
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const value = await response.json().catch(() => null);
  return { status: response.status, value };
}

/**
 * Three profiles as an earlier cdeck left them: the registry and the folders, each with Claude
 * Code's own login in it, and nothing of a fleet. The daemon that is started on them takes those
 * logins over into the fleet's store.
 */
async function seed(world) {
  const first = startDaemon(world);
  await first.start();
  const dirs = new Map();
  for (const one of ACCOUNTS) {
    const added = await call(world, "POST", "profiles", { name: one.name });
    assert.equal(added.status, 200, JSON.stringify(added.value));
    // The add reply is the registry's version 2 record: a login's facts sit under `login`.
    dirs.set(one, added.value.profile.login.dir);
  }
  await first.stop();
  const home = world.env.CDECK_HOME;
  renameSync(home, `${home}-first`);
  mkdirSync(home);
  for (const kept of ["profiles.json", "profiles"]) renameSync(join(`${home}-first`, kept), join(home, kept));
  for (const [one, dir] of dirs) {
    const account = {
      accountUuid: one.uuid,
      organizationUuid: `org-${one.uuid}`,
      emailAddress: `${one.name}@example.test`,
    };
    writeFileSync(join(dir, ".claude.json"), JSON.stringify({ oauthAccount: account }));
    writeFileSync(
      join(dir, ".credentials.json"),
      JSON.stringify({
        claudeAiOauth: {
          accessToken: `fake-${one.name}`,
          refreshToken: `fake-refresh-${one.name}`,
          // Hours past the renewal horizon, so nothing tries to refresh a token that was never real.
          expiresAt: Date.now() + 8 * HOUR,
          scopes: ["user:inference"],
          subscriptionType: "max",
          rateLimitTier: one.tier,
        },
      }),
    );
  }
}

function writeUsage(world, cache) {
  const path = join(world.env.CDECK_HOME, "usage.json");
  writeFileSync(`${path}.new`, JSON.stringify(cache, null, 2));
  renameSync(`${path}.new`, path);
}

/** Keep what the test watches for: every event is timed for it, and the last ranking is kept. */
function note(world, event) {
  world.onEvent?.(event, performance.now());
  if (event.kind !== "ranking") return;
  world.ranking = event;
  world.onRanking?.(event);
}

/** Every event of one block of the change feed, parsed. */
function eventsIn(block) {
  return block
    .split("\n")
    .filter((line) => line.startsWith("data:"))
    .map((line) => JSON.parse(line.slice(5)));
}

/**
 * The daemon's change feed, as the extension follows it. Each event goes to `onEvent` with
 * the moment it arrived; the last ranking is kept. Resolves once the stream is open; its
 * result ends it.
 */
async function followFeed(world) {
  const { port, token } = record(world);
  const controller = new AbortController();
  const response = await fetch(`http://127.0.0.1:${port}/__cdeck/api/events`, {
    headers: { Authorization: `Bearer ${token}` },
    signal: controller.signal,
  });
  const reading = (async () => {
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let pending = "";
    while (true) {
      const { value, done } = await reader.read();
      if (done) return;
      pending += decoder.decode(value);
      for (let at = pending.indexOf("\n\n"); at !== -1; at = pending.indexOf("\n\n")) {
        const block = pending.slice(0, at);
        pending = pending.slice(at + 2);
        for (const event of eventsIn(block)) note(world, event);
      }
    }
  })();
  return async () => {
    controller.abort();
    await reading.catch(() => {});
  };
}

/** Wait until `ready` holds: how long it took in ms, or null when it never did. */
async function until(ready) {
  const started = performance.now();
  while (!ready() && performance.now() - started < 5000) await sleep(20);
  return ready() ? Math.round(performance.now() - started) : null;
}

/** A status bar item as the extension uses it, recording what it was told. */
function statusItem(name) {
  let text = "";
  let tooltip = null;
  const item = {
    name,
    /** How often the extension wrote the text, the hover, or showed the item: each one is a redraw. */
    writes: 0,
    get text() {
      return text;
    },
    set text(value) {
      item.writes += 1;
      text = value;
    },
    get tooltip() {
      return tooltip;
    },
    set tooltip(value) {
      item.writes += 1;
      tooltip = value;
    },
    shown: false,
    show() {
      item.writes += 1;
      item.shown = true;
    },
    hide() {
      item.writes += 1;
      item.shown = false;
    },
    dispose() {},
  };
  return item;
}

/** Just enough VS Code, recording what the extension did with it. */
function stubVscode(world) {
  const recorded = {
    messages: [],
    warnings: [],
    errors: [],
    terminals: [],
    commands: new Map(),
    picks: [],
    logs: [],
    panels: [],
  };
  const disposable = () => ({ dispose() {} });
  const account = statusItem("account");
  const mode = statusItem("mode");
  const items = [account, mode, statusItem("teams")];
  let made = 0;
  const vscode = {
    StatusBarAlignment: { Left: 1, Right: 2 },
    ViewColumn: { Active: -1, Beside: -2 },
    extensions: { getExtension: (id) => (id === "anthropic.claude-code" ? { id } : null) },
    MarkdownString: class {
      constructor(value) {
        this.value = value;
      }
    },
    ThemeColor: class {
      constructor(id) {
        this.id = id;
      }
    },
    ConfigurationTarget: { Global: 1, Workspace: 2 },
    ProgressLocation: { Notification: 15 },
    Uri: { parse: (value) => ({ toString: () => value }) },
    env: { openExternal: async () => true },
    workspace: {
      workspaceFolders: [{ name: "project", uri: { fsPath: join(world.scratch, "project") } }],
      onDidChangeConfiguration: () => disposable(),
      registerTextDocumentContentProvider: () => disposable(),
      getConfiguration: (section) => ({
        // The scratch binary, so a terminal flow could find it; none runs here.
        get: (key, fallback) => (section === "cdeck" && key === "path" ? binary : fallback),
        inspect: () => ({}),
        update: async () => {},
      }),
    },
    window: {
      createStatusBarItem: () => items[Math.min(made++, items.length - 1)],
      createOutputChannel: () => ({
        appendLine: (line) => {
          recorded.logs.push(line);
        },
        show() {},
        dispose() {},
      }),
      createTerminal: (options) => {
        const command = [options.shellPath, ...(options.shellArgs ?? [])].join(" ");
        recorded.terminals.push(command);
        return { show() {}, sendText() {}, dispose() {} };
      },
      showInformationMessage: async (text, ...actions) => {
        recorded.messages.push(text);
        return actions[0] ?? null;
      },
      showWarningMessage: async (text, options, ...actions) => {
        recorded.warnings.push({ text, options, actions });
        return actions[0] ?? null;
      },
      showErrorMessage: async (text) => {
        recorded.errors.push(text);
        return null;
      },
      showInputBox: async () => null,
      withProgress: (options, task) =>
        task({ report() {} }, { isCancellationRequested: false, onCancellationRequested: () => disposable() }),
      showQuickPick: async (choices, options) => {
        recorded.picks.push(choices);
        return recorded.answer?.(choices, options) ?? null;
      },
      onDidChangeWindowState: () => disposable(),
      registerWebviewViewProvider: () => disposable(),
      createWebviewPanel: (type, title, column, options) => {
        const panel = {
          type,
          title,
          options,
          webview: { html: "", onDidReceiveMessage: () => disposable() },
          reveal() {},
          onDidDispose: () => disposable(),
          dispose() {},
        };
        recorded.panels.push(panel);
        return panel;
      },
    },
    commands: {
      registerCommand: (name, handler) => {
        recorded.commands.set(name, handler);
        return disposable();
      },
      executeCommand: async () => {},
    },
  };
  return { vscode, recorded, account, mode };
}

/** The extension's entry, with `vscode` answered by the stub. */
function load(vscode) {
  const original = Module._load;
  Module._load = (request, parent, isMain) => (request === "vscode" ? vscode : original(request, parent, isMain));
  try {
    return require("../extension/src/extension.js");
  } finally {
    Module._load = original;
  }
}
