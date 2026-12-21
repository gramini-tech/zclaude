// The real extension, activated in a hand-written `vscode`, against a scratch Rust daemon.
//
// Nothing is faked below the extension: every read and write is an HTTP call to rust/target/debug/zclaude
// (skipped, with a reason, until it is built), which runs with HOME and ZCLAUDE_HOME under a fresh
// directory in the repo's tmp/, and every refresh after the first comes from api/events. The scratch
// home is seeded through the daemon's own API (a profile added, a sign-in begun and finished), bar the
// two files Claude Code writes at a sign-in and the usage cache, which Anthropic's answer writes; those
// are written here, as the test world. Nothing reaches the real ~/.zclaude, ~/.claude, the Keychain,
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
const binary = join(root, "rust", "target", "debug", "zclaude");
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

/** A moment as the daemon prints a spend-by time: "14:20" within a day, "Sat 14:20" beyond it. */
function clock(at, now) {
  const time = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" }).format(at);
  if (at - now < DAY) return time;
  const weekday = new Intl.DateTimeFormat(undefined, { weekday: "short" }).format(at);
  return `${weekday} ${time}`;
}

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

describe("the live order as the hover words it", () => {
  const { orderLines } = require("../extension/src/hover.js");
  const now = Date.parse("2026-12-20T10:00:00Z");
  const ranking = (tiers) => ({ at: now, tiers });

  it("names, per tier, the account that goes next first and in bold, with when its room must start being spent", () => {
    const soon = now + 2 * HOUR;
    const work = { name: "work", deadline: soon };
    const lines = orderLines(ranking({ T1: [work], T2: [work], T3: [work], T4: [work] }), now);
    assert.deepEqual(lines, [
      `$(list-ordered) **Order** rank T1, T2, T3, T4 → **work** (spend by ${clock(soon, now)})`,
    ]);
  });

  it("puts tiers that share an order on one line, each other order on its own, and an account with no deadline last as a reserve", () => {
    const soon = now + 90 * 60_000;
    const nextWeek = now + 4 * DAY;
    const work = { name: "work", deadline: soon };
    const spare = { name: "spare", deadline: null };
    const lines = orderLines(ranking({ T1: [work, spare], T2: [work, spare], T3: [spare], T4: [spare] }), now);
    assert.deepEqual(lines, [
      `$(list-ordered) **Order** rank T1, T2 → **work** (spend by ${clock(soon, now)}) then spare`,
      `$(list-ordered) rank T3, T4 → **spare**`,
    ]);
    const [later] = orderLines(ranking({ T2: [{ name: "pro", deadline: nextWeek }] }), now);
    assert.equal(later, `$(list-ordered) **Order** rank T2 → **pro** (spend by ${clock(nextWeek, now)})`);
    assert.match(later, /spend by \w{3} \d/u, "beyond a day the weekday is said");
  });

  it("says when no account has room, and nothing when the daemon gave no ranking", () => {
    assert.deepEqual(orderLines(ranking({ T1: [], T2: [], T3: [], T4: [] }), now), [
      "$(list-ordered) **Order** no account has room",
    ]);
    assert.deepEqual(orderLines(null, now), []);
    assert.deepEqual(orderLines({ tiers: null }, now), []);
  });
});

describe("where the extension finds zclaude", () => {
  const { findBinary } = require("../extension/src/cli.js");
  const env = { HOME: "/Users/u", ZCLAUDE_HOME: "/Users/u/.zclaude", PATH: "/usr/bin:/bin" };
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
    const { tried, access } = looking("/opt/homebrew/bin/zclaude");
    assert.equal(findBinary({ env, platform: "darwin", setting: "", access }), "/opt/homebrew/bin/zclaude");
    assert.deepEqual(tried, [
      "/usr/bin/zclaude",
      "/bin/zclaude",
      "/Users/u/.zclaude/bin/zclaude",
      "/Users/u/.local/bin/zclaude",
      "/Users/u/bin/zclaude",
      "/opt/homebrew/bin/zclaude",
    ]);
    // The search stops at the first one that runs, so `/usr/local/bin` is never asked.
    assert.equal(
      findBinary({ env, platform: "darwin", access: looking("/usr/local/bin/zclaude").access }),
      "/usr/local/bin/zclaude",
    );
  });

  it("takes the setting over everything, and finds the managed install wherever ZCLAUDE_HOME is", () => {
    const first = looking("/set/zclaude");
    assert.equal(
      findBinary({ env, platform: "darwin", setting: " /set/zclaude ", access: first.access }),
      "/set/zclaude",
    );
    assert.deepEqual(first.tried, ["/set/zclaude"]);
    const elsewhere = looking("/elsewhere/zclaude/bin/zclaude");
    const found = findBinary({
      env: { ...env, ZCLAUDE_HOME: "/elsewhere/zclaude" },
      platform: "darwin",
      access: elsewhere.access,
    });
    assert.equal(found, "/elsewhere/zclaude/bin/zclaude");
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
      ZCLAUDE_HOME: join(world.scratch, "zclaude"),
      ZCLAUDE_NO_KEYCHAIN: "1",
    };
    world.saved = Object.fromEntries(Object.keys(world.env).map((key) => [key, process.env[key]]));
    world.daemon = startDaemon(world);
    await world.daemon.start();
    assert.notEqual(world.daemon.record().port, REAL_DAEMON_PORT, "the scratch daemon never takes the real one's port");
    await seed(world);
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

  it("shows the item at once, and its first render carries the order, the rows and the bar", async () => {
    const { vscode, recorded, account, mode } = stubVscode(world);
    Object.assign(world, { recorded, account });
    world.hover = () => account.tooltip?.value ?? "";
    const { hover } = world;
    Object.assign(process.env, world.env);
    const extension = load(vscode);
    world.manifest = require("../extension/package.json");
    extension.activate({ subscriptions: [] });
    assert.ok(account.shown, "the item is on screen before anything is asked of the daemon");
    const took = await until(() => hover().includes("**Order**"));
    const first = hover();
    world.log.push(`first render: bar "${account.text}" ${took} ms after activation; hover:\n${first}`);
    assert.notEqual(took, null, "the first render shows the order");
    assert.ok(took < WITHIN_MS, `the first render took ${took} ms`);

    const { tiers, accounts } = world.ranking;
    const deadline = (name) => tiers.T2.find((row) => row.name === name).deadline;
    const now = Date.now();
    const expected =
      `$(list-ordered) **Order** rank T1, T2, T3, T4, T5 → **work** (spend by ${clock(deadline("work"), now)})` +
      ` then pro (spend by ${clock(deadline("pro"), now)}) then spare`;
    assert.ok(first.includes(expected), `the order line reads: ${expected}`);
    assert.deepEqual(
      accounts.map((one) => one.name).toSorted(byName),
      ACCOUNTS.map((one) => one.name).toSorted(byName),
    );
    for (const word of [
      "<b>work</b>",
      "<b>pro</b>",
      "<b>spare</b>",
      "Default login",
      "pro@example.test",
      "&nbsp;40%",
      "&nbsp;10%",
    ]) {
      assert.ok(first.includes(word), `the hover carries ${word}`);
    }
    assert.equal(account.text, "zc $(circle-slash)", "the default login is signed out, so the bar marks it");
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
    const took = await until(() => account.text === "zc pro $(warning)");
    world.log.push(
      `after POST use pro: bar "${account.text}" ${Math.round(performance.now() - world.written)} ms after the write; hover:\n${hover()}`,
    );
    assert.notEqual(took, null, "the bar names the new account");
    assert.ok(took < WITHIN_MS, `the re-render took ${took} ms`);
    assert.match(hover(), /#### \$\(account\) pro\n/u, "the hover leads with the new account");
    assert.notEqual(hover(), before);
    assert.ok(hover().includes("**Order**"), "the order is still shown after the re-render");
    // The write was the command line's, so the editor said nothing: the bar moved on the event alone.
    assert.deepEqual(recorded.messages, []);
  });

  it("redraws nothing when a refresh finds nothing changed, and nothing for a routed request", async () => {
    const { account } = world;
    const bar = require("../extension/src/bar.js");
    await bar.refreshAll();
    const settled = account.writes;
    await bar.refreshAll();
    await bar.refreshAll();
    assert.equal(account.writes, settled, "an unchanged refresh writes nothing (owner, 21 Dec: the bar flickered)");
    const { state } = require("../extension/src/host.js");
    bar.refreshSoon({ kind: "request" });
    assert.equal(state.refreshTimer, null, "a routed request's announcement starts no refresh");
    bar.refreshSoon({ kind: "files" });
    assert.notEqual(state.refreshTimer, null, "a change of the files does");
    await sleep(400);
    assert.equal(account.writes, settled, "and redraws nothing when the files hold what the bar shows");
  });

  it("re-renders within a second of the daemon announcing a new ranking", async () => {
    const { account, hover } = world;
    // A five-hour window opens on the reserve an hour out: it lapses first, so it goes to the front.
    const now = Date.now();
    const cache = usageCache(now);
    cache.accounts[keyOf(ACCOUNTS[2])].fiveHour = { pct: 20, resetsAt: now + HOUR };
    await call(world, "POST", "use", { name: "work" });
    await until(() => account.text === "zc work $(warning)");
    const announced = { at: null };
    world.onRanking = (event) => {
      if (event.tiers.T2[0]?.name === "spare") announced.at ??= performance.now();
    };
    const written = performance.now();
    writeUsage(world, cache);
    assert.ok(await until(() => announced.at !== null), "the daemon announced the new ranking");
    const took = await until(() => /→ \*\*spare\*\* \(spend by/u.test(hover()));
    world.log.push(
      `after the ranking changed: announced ${Math.round(announced.at - written)} ms after the file was written; ` +
        `hover ${took} ms after the announcement:\n${hover()}`,
    );
    assert.notEqual(took, null, "the hover shows the new order");
    assert.ok(took < WITHIN_MS, `the re-render took ${took} ms`);
    const spareBy = clock(now + HOUR, Date.now()).replaceAll(" ", "\\s");
    assert.match(hover(), new RegExp(`→ \\*\\*spare\\*\\* \\(spend by ${spareBy}\\) then work \\(spend by`, "u"));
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
    writeFileSync(join(world.env.ZCLAUDE_HOME, "accounts.json"), JSON.stringify({ active: "spare", since, pins: {} }));
    assert.ok(await until(() => heard.at !== null), "the daemon announced the file");
    const took = await until(() => account.text === "zc spare $(warning)");
    world.log.push(
      `after accounts.json was written outside the API: announced ${Math.round(heard.at - written)} ms after the write; bar "${account.text}" ${took} ms after the announcement`,
    );
    assert.notEqual(took, null, "the bar names the account the file names (GET use says what the file says)");
    assert.ok(took < WITHIN_MS, `the re-render took ${took} ms`);
  });

  it("sets a profile's roles and the routing mode from the editor, and the hover follows on the daemon's event", async () => {
    const { recorded, hover } = world;
    recorded.answer = (choices) => choices.filter((one) => ["researcher", "coding"].includes(one.label));
    await recorded.commands.get("zclaude.setRoles")("pro");
    const roles = await call(world, "GET", "roles");
    assert.equal(roles.status, 200, JSON.stringify(roles.value));
    const pro = roles.value.profiles.find((one) => one.name === "pro");
    assert.deepEqual(pro.roles, ["researcher", "coding"], "the daemon holds what the editor sent");
    assert.equal(roles.value.inUse, true);
    const took = await until(() => hover().includes("researcher, coding") && hover().includes("**Roles** balance"));
    assert.notEqual(took, null, "the hover shows the roles and the mode");
    assert.ok(took < WITHIN_MS, `the re-render took ${took} ms`);
    assert.ok(hover().includes("[Set roles](command:zclaude.setRoles)"));

    recorded.answer = (choices) => choices.find((one) => one.mode === "failover");
    await recorded.commands.get("zclaude.rolesMode")();
    assert.equal((await call(world, "GET", "roles")).value.mode, "failover");
    assert.notEqual(await until(() => hover().includes("**Roles** failover")), null);

    // A refusal is the daemon's own words, said by the editor, and nothing changed.
    recorded.answer = () => [{ label: "master" }];
    const before = recorded.errors.length;
    await recorded.commands.get("zclaude.setRoles")("ghost");
    assert.equal(recorded.errors.length, before + 1);
    assert.match(recorded.errors.at(-1), /Could not set the roles of ghost: There is no profile named "ghost"/u);
    recorded.answer = null;
    world.log.push(`roles round trip: pro holds ${pro.roles.join(", ")}, mode now failover`);
  });

  it("opens the console in an editor tab on a link the daemon minted for a frame, which opens a framed session once", async () => {
    const { recorded } = world;
    await recorded.commands.get("zclaude.openConsole")();
    const [panel] = recorded.panels;
    assert.equal(panel.options.enableScripts, false);
    const link = /<iframe src="([^"]+)"/u.exec(panel.webview.html)[1];
    assert.match(link, /^http:\/\/127\.0\.0\.1:\d+\/__zclaude\/app\?ticket=/u);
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
    const page = await fetch(new URL("/__zclaude/app", link), { headers: { cookie: sent } });
    assert.equal(page.status, 200);
    assert.match(page.headers.get("content-security-policy"), /frame-ancestors vscode-webview:/u);
    const script = await fetch(new URL("/__zclaude/app/pages/add.js", link), { headers: { cookie: sent } });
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
  return "rust/target/debug/zclaude is not built; run `cargo build --manifest-path rust/Cargo.toml`";
}

/** The scratch daemon's record (port and token), from its own router.json. */
function record(world) {
  const path = join(world.env.ZCLAUDE_HOME, "router", "router.json");
  try {
    return JSON.parse(readFileSync(path, "utf8"));
  } catch {
    return null;
  }
}

/** `start()` runs `zclaude router serve --port 0` and resolves with its record; `stop()` ends it. */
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
      const path = join(world.env.ZCLAUDE_HOME, "router", "router.json");
      for (let waited = 0; waited < 50 && existsSync(path); waited += 1) await sleep(100);
      world.log.push(`scratch daemon ${running.pid} stopped`);
    },
  };
}

/** One call of the daemon's API from outside the editor, as the command line or the console makes it. */
async function call(world, method, path, body) {
  const { port, token } = record(world);
  const response = await fetch(`http://127.0.0.1:${port}/__zclaude/api/${path}`, {
    method,
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const value = await response.json().catch(() => null);
  return { status: response.status, value };
}

/**
 * Three profiles, each added through the API and signed in the way a sign-in is judged:
 * `begin` takes a snapshot, Claude Code's own two files are written, `finish` binds the account.
 */
async function seed(world) {
  for (const one of ACCOUNTS) {
    const added = await call(world, "POST", "profiles", { name: one.name });
    assert.equal(added.status, 200, JSON.stringify(added.value));
    const login = `profiles/${one.name}/login`;
    const begun = await call(world, "POST", login, { step: "begin" });
    assert.equal(begun.status, 200, JSON.stringify(begun.value));
    // The add reply is the registry's version 2 record: a login's facts sit under `login`.
    const { dir } = added.value.profile.login;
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
    const finished = await call(world, "POST", login, { step: "finish", handle: begun.value.handle });
    assert.equal(finished.value?.bound, true, JSON.stringify(finished.value));
  }
}

function writeUsage(world, cache) {
  const path = join(world.env.ZCLAUDE_HOME, "usage.json");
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
  const response = await fetch(`http://127.0.0.1:${port}/__zclaude/api/events`, {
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
  let made = 0;
  const vscode = {
    StatusBarAlignment: { Left: 1, Right: 2 },
    ViewColumn: { Active: -1 },
    extensions: { getExtension: (id) => (id === "anthropic.claude-code" ? { id } : null) },
    MarkdownString: class {
      constructor(value) {
        this.value = value;
      }
    },
    ConfigurationTarget: { Global: 1, Workspace: 2 },
    ProgressLocation: { Notification: 15 },
    Uri: { parse: (value) => ({ toString: () => value }) },
    env: { openExternal: async () => true },
    workspace: {
      workspaceFolders: [{ name: "project", uri: { fsPath: join(world.scratch, "project") } }],
      onDidChangeConfiguration: () => disposable(),
      getConfiguration: (section) => ({
        // The scratch binary, so a terminal flow could find it; none runs here.
        get: (key, fallback) => (section === "zclaude" && key === "path" ? binary : fallback),
        inspect: () => ({}),
        update: async () => {},
      }),
    },
    window: {
      createStatusBarItem: () => (made++ === 0 ? account : mode),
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
      createWebviewPanel: (type, title, column, options) => {
        const panel = {
          type,
          title,
          options,
          webview: { html: "" },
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
