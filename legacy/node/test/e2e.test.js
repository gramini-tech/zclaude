// End-to-end: run the real bin/zclaude.js as a child process (non-TTY) against
// a fake Z.ai server and a fake claude, and check what claude receives.

import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";
import { execFile, spawn } from "node:child_process";
import { chmod, mkdir, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { hostname } from "node:os";
import { delimiter, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { after, before, describe, it } from "node:test";

import { HISTORY_DIRS, SHARED_DIRS } from "../src/profiles/share.js";
import { tempHome } from "./helpers.js";

const byName = (a, b) => a.localeCompare(b);

const BIN = fileURLToPath(new URL("../bin/zclaude.js", import.meta.url));
const GOOD_KEY = "0123456789abcdef0123.ABCDEFGHIJKLMNOPQRSTUV";

function startFakeZai() {
  const requests = [];
  const server = createServer((request, response) => {
    requests.push({ url: request.url, authorization: request.headers.authorization ?? null });
    const send = (status, body) => {
      response.writeHead(status, { "Content-Type": "application/json" });
      response.end(JSON.stringify(body));
    };
    if (request.url === "/api/coding/paas/v4/models") {
      if (request.headers.authorization !== `Bearer ${GOOD_KEY}`) return send(401, { error: { message: "bad key" } });
      return send(200, { object: "list", data: [{ id: "glm-5.3" }, { id: "glm-5.3-flash" }, { id: "glm-5.2" }] });
    }
    if (request.url === "/api/monitor/usage/quota/limit") {
      return send(200, { code: 200, data: { level: "pro", limits: [{ type: "TOKENS_LIMIT", percentage: 42 }] } });
    }
    return send(404, { code: 404, msg: "not found" });
  });
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () =>
      resolve({ server, requests, base: `http://127.0.0.1:${server.address().port}` }),
    );
  });
}

/**
 * The contents of ~/.claude that zclaude is responsible for. Claude Code
 * writes .device-keys.json in the home directory whatever CLAUDE_CONFIG_DIR
 * says, so it is excluded by name rather than by weakening the comparison.
 */
function listing(entries) {
  return entries.filter((name) => name !== ".device-keys.json").toSorted((x, y) => x.localeCompare(y));
}

function run(args, env, { cwd } = {}) {
  return new Promise((resolve) => {
    execFile(process.execPath, [BIN, ...args], { env, cwd, encoding: "utf8" }, (error, stdout, stderr) => {
      resolve({ code: error ? error.code : 0, stdout, stderr });
    });
  });
}

describe("end to end", () => {
  let home;
  let zai;
  let fakeClaude;
  let captureFile;
  let env;

  before(async () => {
    home = await tempHome();
    zai = await startFakeZai();
    const binDir = join(home.dir, "bin");
    await mkdir(binDir, { recursive: true });
    fakeClaude = join(binDir, "claude");
    captureFile = join(home.dir, "capture.json");
    await writeFile(
      fakeClaude,
      [
        "#!/bin/sh",
        'if [ "$1" = "--version" ]; then echo "fake-claude 9.9.9"; exit 0; fi',
        // The real claude writes this file in the home directory whatever
        // CLAUDE_CONFIG_DIR says, so the fake one does too: the boundary
        // assertions have to hold against what actually happens.
        'mkdir -p "$HOME/.claude" && printf "{}" > "$HOME/.claude/.device-keys.json"',
        `node -e 'require("fs").writeFileSync(process.env.ZC_CAPTURE, JSON.stringify({ argv: process.argv.slice(1), env: process.env }))' -- "$@"`,
        'exit "${ZC_EXIT:-0}"',
      ].join("\n"),
    );
    await chmod(fakeClaude, 0o755);
    env = {
      PATH: process.env.PATH,
      HOME: home.dir,
      ZCLAUDE_HOME: join(home.dir, ".zclaude"),
      ZCLAUDE_NO_KEYCHAIN: "1",
      ZCLAUDE_CLAUDE_BIN: fakeClaude,
      ZCLAUDE_BASE_URL: zai.base,
      ZC_CAPTURE: captureFile,
      NO_COLOR: "1",
    };
    // A Z.ai profile, added the way a script would: the key arrives once in
    // ZAI_API_KEY, is checked against Z.ai, and is stored under the profile.
    const added = await run(["account", "add", "zai", "--provider", "zai", "--share", "none"], {
      ...env,
      ZAI_API_KEY: GOOD_KEY,
    });
    assert.equal(added.code, 0, added.stderr);
  });
  after(async () => {
    zai.server.close();
    await home.cleanup();
  });

  const capture = async () => JSON.parse(await readFile(captureFile, "utf8"));

  it("launches claude on Z.ai with the documented environment and passes arguments through", async () => {
    const result = await run(["--account", "zai", "-p", "hello world"], {
      ...env,
      ANTHROPIC_API_KEY: "sk-ant-should-vanish",
    });
    assert.equal(result.code, 0, result.stderr);
    const got = await capture();
    assert.deepEqual(got.argv, ["-p", "hello world"]);
    assert.equal(got.env.ANTHROPIC_AUTH_TOKEN, GOOD_KEY);
    assert.equal(got.env.ANTHROPIC_BASE_URL, `${zai.base}/api/anthropic`);
    assert.equal(got.env.ANTHROPIC_MODEL, "glm-5.4[1m]");
    assert.equal(got.env.CLAUDE_CODE_SUBAGENT_MODEL, "glm-5.3-flash[1m]");
    assert.equal(got.env.ANTHROPIC_API_KEY, undefined);
    assert.match(result.stderr, /Z\.ai GLM Coding Plan \(pro\) .* tokens 42%/u);
    assert.match(result.stderr, /Launching claude on glm-5\.4/u);
    assert.doesNotMatch(result.stderr, new RegExp(GOOD_KEY, "u"), "key never printed");
  });

  it("writes a redacted run log that a post-mortem can read back", async () => {
    const result = await run(["--account", "zai", "-p", "logged"], {
      ...env,
      ZCLAUDE_LOG_LEVEL: "trace",
    });
    assert.equal(result.code, 0, result.stderr);
    const shown = await run(["self", "log"], env);
    assert.equal(shown.code, 0, shown.stderr);
    assert.match(shown.stdout, /run started/u);
    assert.match(shown.stdout, /credential resolved.*"source":"file"/u);
    assert.match(shown.stdout, /spawning claude/u);
    assert.match(shown.stdout, /claude exited.*"code":0/u);
    assert.match(shown.stdout, /http +response.*"status":200/u);
    assert.doesNotMatch(shown.stdout, new RegExp(GOOD_KEY, "u"), "key never logged");
    const json = await run(["self", "log", "--json"], env);
    const entries = JSON.parse(json.stdout);
    assert.equal(entries[0].msg, "run started");
    assert.deepEqual(entries[0].argv, ["--account", "zai", "-p", "logged"]);
    assert.ok(
      entries.some((entry) => entry.cat === "http" && entry.msg === "request"),
      "trace level captured requests",
    );
    const pathOnly = await run(["self", "log", "--path"], env);
    assert.match(pathOnly.stdout.trim(), /zclaude-\d{8}-\d{6}-\d{3}-\d+\.log$/u);
    const failed = await run(["--account", "nope"], env);
    assert.match(failed.stderr, /Run log: .*zclaude-.*\.log/u);
    const quiet = await run(["--account", "zai", "--quiet"], env);
    assert.equal(quiet.code, 0);
    assert.doesNotMatch(quiet.stderr, /Launching claude/u);
    const none = await run(["--account", "zai", "--no-log"], {
      ...env,
      ZCLAUDE_LOG_DIR: join(home.dir, "nologs"),
    });
    assert.equal(none.code, 0);
    assert.equal((await run(["self", "log"], { ...env, ZCLAUDE_LOG_DIR: join(home.dir, "nologs") })).code, 2);
  });

  it("never modifies Claude Code's own config files; everything reaches claude through the environment", async () => {
    // The Z.ai profile's own config directory is where its user-tier settings
    // live, so that is where a conflicting env block has to be to apply.
    const claudeDir = join(env.ZCLAUDE_HOME, "profiles", "zai", "home");
    await mkdir(claudeDir, { recursive: true });
    const settings = join(claudeDir, "settings.json");
    const legacy = join(home.dir, ".claude.json");
    const settingsText = JSON.stringify(
      { model: "opus", env: { CLAUDE_CODE_SUBAGENT_MODEL: "sonnet", ANTHROPIC_BASE_URL: "https://elsewhere.example" } },
      null,
      2,
    );
    const legacyText = JSON.stringify({ hasCompletedOnboarding: true, mcpServers: {} });
    await writeFile(settings, settingsText);
    await writeFile(legacy, legacyText);
    const before = listing(await readdir(claudeDir));
    const refused = await run(["--account", "zai", "-p", "untouched"], env);
    assert.equal(refused.code, 2, "a conflicting env block stops a non-interactive launch");
    assert.match(refused.stderr, /ANTHROPIC_BASE_URL: settings\.json has https:\/\/elsewhere\.example/u);
    assert.match(refused.stderr, /never edits Claude Code's files/u);
    assert.doesNotMatch(refused.stderr, /CLAUDE_CODE_SUBAGENT_MODEL/u, "the sonnet alias is not a conflict");
    const result = await run(["--account", "zai", "-p", "untouched"], {
      ...env,
      ZCLAUDE_ALLOW_SETTINGS_OVERRIDE: "1",
    });
    assert.equal(result.code, 0, result.stderr);
    assert.match(result.stderr, /Continuing because ZCLAUDE_ALLOW_SETTINGS_OVERRIDE/u);
    assert.equal(await readFile(settings, "utf8"), settingsText);
    assert.equal(await readFile(legacy, "utf8"), legacyText);
    assert.deepEqual(listing(await readdir(claudeDir)), before);
    const got = await capture();
    assert.equal(got.env.ANTHROPIC_BASE_URL, `${zai.base}/api/anthropic`, "override travels in the environment");
    await writeFile(
      settings,
      JSON.stringify({
        env: { ANTHROPIC_BASE_URL: `${zai.base}/api/anthropic`, CLAUDE_CODE_SUBAGENT_MODEL: "sonnet" },
      }),
    );
    const matching = await run(["--account", "zai", "-p", "same"], env);
    assert.equal(matching.code, 0, "identical values and aliases are not conflicts");
    await rm(settings, { force: true });
    await rm(legacy, { force: true });
  });

  it("propagates claude's exit code", async () => {
    const result = await run(["--account", "zai"], { ...env, ZC_EXIT: "7" });
    assert.equal(result.code, 7);
  });

  it("launches the plain profile untouched and forwards --model", async () => {
    const result = await run(["--account", "claude", "--model", "opus", "-p", "x"], {
      ...env,
      ANTHROPIC_API_KEY: "keep",
    });
    assert.equal(result.code, 0, result.stderr);
    const got = await capture();
    assert.deepEqual(got.argv, ["--model", "opus", "-p", "x"]);
    assert.equal(got.env.CLAUDE_CONFIG_DIR, undefined, "the default profile must never set a config directory");
    assert.equal(got.env.ANTHROPIC_BASE_URL, undefined);
    assert.equal(got.env.ANTHROPIC_API_KEY, "keep");
    assert.ok(zai.requests.some((r) => r.url.includes("models")));
  });

  it("uses project config over user config and forwards passthrough env lines", async () => {
    const cwd = join(home.dir, "project");
    await mkdir(join(cwd, ".zclaude"), { recursive: true });
    await writeFile(
      join(cwd, ".zclaude", "env"),
      "ZCLAUDE_MODEL=glm-5.2\nZCLAUDE_PROFILE=zai\nMY_EXTRA=from-project\n",
    );
    await mkdir(env.ZCLAUDE_HOME, { recursive: true });
    await writeFile(
      join(env.ZCLAUDE_HOME, "settings"),
      "ZCLAUDE_MODEL=glm-5.3\nZCLAUDE_FAST_MODEL=glm-5.3-flash\nMY_EXTRA=from-user\nONLY_USER=1\n",
    );
    const result = await run([], env, { cwd });
    assert.equal(result.code, 0, result.stderr);
    const got = await capture();
    assert.equal(got.env.ANTHROPIC_MODEL, "glm-5.2[1m]");
    assert.equal(got.env.MY_EXTRA, "from-project");
    assert.equal(got.env.ONLY_USER, "1");
  });

  it("a profile named by a committed config file that does not exist here asks instead of failing", async () => {
    const cwd = join(home.dir, "teammate");
    await mkdir(join(cwd, ".zclaude"), { recursive: true });
    await writeFile(join(cwd, ".zclaude", "env"), "ZCLAUDE_PROFILE=their-profile\n");
    const result = await run([], env, { cwd });
    assert.equal(result.code, 2);
    assert.match(result.stderr, /names the profile "their-profile", which does not exist here/u);
    assert.match(result.stderr, /No profile selected and no terminal to ask/u, "with a terminal this is the menu");
    const flag = await run(["--account", "their-profile"], env, { cwd });
    assert.match(flag.stderr, /Unknown profile "their-profile"/u, "an explicit flag is still an error");
  });

  it("exits 5 when the key for a new Z.ai profile is rejected, and keeps no half-made profile", async () => {
    await writeFile(captureFile, "{}");
    const result = await run(["account", "add", "bad", "--provider", "zai"], {
      ...env,
      ZAI_API_KEY: "0123456789abcdef0123.badbadbadbadbadbad",
    });
    assert.equal(result.code, 5, result.stderr);
    assert.match(result.stderr, /rejected ZAI_API_KEY \(HTTP 401: bad key\)/u);
    assert.match(result.stderr, /Removed the unfinished profile "bad"/u);
    const names = JSON.parse((await run(["account", "list", "--json"], env)).stdout).map((row) => row.name);
    assert.ok(!names.includes("bad"), "the failed add left nothing behind");
    assert.equal(await readFile(captureFile, "utf8"), "{}");
  });

  it("warns but still launches when Z.ai is unreachable", async () => {
    const result = await run(["--account", "zai"], {
      ...env,
      ZCLAUDE_BASE_URL: "http://127.0.0.1:1",
    });
    assert.equal(result.code, 0, result.stderr);
    assert.match(result.stderr, /Could not reach 127\.0\.0\.1:1/u);
    assert.match(result.stderr, /Skipping key validation/u);
  });

  it("exits 4 without a credential in a non-interactive session", async () => {
    assert.equal((await run(["account", "add", "nokey", "--provider", "zai", "--no-login"], env)).code, 0);
    const result = await run(["--account", "nokey"], env);
    assert.equal(result.code, 4);
    assert.match(result.stderr, /Profile "nokey" has no Z\.ai key stored/u);
    assert.equal((await run(["account", "remove", "nokey", "--yes"], env)).code, 0);
  });

  it("exits 2 for an unknown profile and 3 when claude is missing", async () => {
    assert.equal((await run(["--account", "nope"], env)).code, 2);
    const missing = await run(["--account", "zai"], { ...env, ZCLAUDE_CLAUDE_BIN: "/nonexistent/claude" });
    assert.equal(missing.code, 3);
    assert.match(missing.stderr, /claude\.ai\/install\.sh/u);
  });

  it("treats a hand-written ~/.zclaude/profiles/*.env file as nothing at all", async () => {
    const dir = join(env.ZCLAUDE_HOME, "profiles");
    await mkdir(dir, { recursive: true });
    await writeFile(join(dir, "team.env"), "# name: Team\nZCLAUDE_ZAI=1\nTEAM_TOKEN=abc\n");
    const result = await run(["--account", "team"], env);
    assert.equal(result.code, 2);
    assert.match(result.stderr, /Unknown profile "team"/u);
    await rm(join(dir, "team.env"));
  });

  it("a named profile launches claude in its own config directory and leaves ~/.claude alone", async () => {
    const claudeDir = join(home.dir, ".claude");
    await mkdir(join(claudeDir, "agents"), { recursive: true });
    await writeFile(join(claudeDir, "agents", "reviewer.md"), "shared agent\n");
    await writeFile(join(claudeDir, "settings.json"), JSON.stringify({ env: { ANTHROPIC_API_KEY: "sk-secret" } }));
    await writeFile(
      join(claudeDir, ".claude.json"),
      JSON.stringify({ theme: "dark", oauthAccount: { emailAddress: "me@x.y" } }),
    );
    const before = listing(await readdir(claudeDir));
    const claudeJson = await readFile(join(claudeDir, ".claude.json"), "utf8");
    const settingsJson = await readFile(join(claudeDir, "settings.json"), "utf8");

    const added = await run(["account", "add", "work", "--provider", "anthropic", "--yes"], env);
    assert.equal(added.code, 0, added.stderr);
    assert.match(added.stderr, /Created "work"/u);

    const listed = await run(["account", "list", "--json"], env);
    const [builtin, ...rows] = JSON.parse(listed.stdout);
    assert.equal(builtin.name, "claude");
    assert.equal(builtin.builtin, true, "the default login is listed first, as itself");
    const record = rows.find((row) => row.name === "work");
    assert.equal(record.name, "work");
    assert.equal(record.provider, "anthropic");
    assert.deepEqual(record.share, { config: true, history: true });
    assert.equal(record.signedIn, false, "a fresh profile is signed out, whatever the default login says");

    const launched = await run(["--account", "work", "-p", "hi"], env);
    assert.equal(launched.code, 0, launched.stderr);
    const got = await capture();
    assert.equal(got.env.CLAUDE_CONFIG_DIR, join(env.ZCLAUDE_HOME, "profiles", "work", "home"));
    assert.deepEqual(got.argv, ["-p", "hi"], "no router, so nothing is injected on the command line");
    const shared = JSON.parse(await readFile(join(got.env.CLAUDE_CONFIG_DIR, "settings.json"), "utf8"));
    assert.equal(shared.env, undefined, "the profile's settings.json never carries authentication keys");

    const seeded = JSON.parse(await readFile(join(got.env.CLAUDE_CONFIG_DIR, ".claude.json"), "utf8"));
    assert.equal(seeded.theme, "dark");
    assert.equal(seeded.oauthAccount, undefined, "identity is never copied into a profile");
    assert.equal(
      await readFile(join(got.env.CLAUDE_CONFIG_DIR, "agents", "reviewer.md"), "utf8"),
      "shared agent\n",
      "shared directories are reachable from inside the profile",
    );

    const shown = await run(["account", "show", "work", "--json"], env);
    const detail = JSON.parse(shown.stdout);
    assert.match(detail.credentialService, /^Claude Code-credentials-[\da-f]{8}$/u);

    const status = await run(["self", "info", "--json"], env);
    const report = JSON.parse(status.stdout);
    assert.deepEqual(
      report.profiles.map((profile) => profile.name),
      ["work", "zai"],
    );
    assert.equal(report.inheritedConfigDir, null);
    const statusText = await run(["self", "info"], env);
    assert.match(statusText.stdout, /profiles\s+work anthropic · signed out · shares config \+ history/u);
    assert.match(statusText.stdout, /zai zai · z\.ai coding plan · shares nothing/u);
    const pinned = await run(["self", "info"], { ...env, CLAUDE_CONFIG_DIR: "/pinned/elsewhere" });
    assert.match(pinned.stdout, /config dir\s+\/pinned\/elsewhere .*inherited from this shell/u);

    const removed = await run(["account", "remove", "work", "--yes"], env);
    assert.equal(removed.code, 0, removed.stderr);
    assert.deepEqual(
      JSON.parse((await run(["account", "list", "--json"], env)).stdout).map((row) => row.name),
      ["claude", "zai"],
    );
    // The contract with the default installation: zclaude may create the empty
    // shared directories profiles link to (and fold settings back into
    // settings.json, which no edit here provoked), but it never writes
    // .claude.json or a credential, and never removes anything.
    const after = listing(await readdir(claudeDir));
    for (const name of before) assert.ok(after.includes(name), `${name} survives`);
    const created = after.filter((name) => !before.includes(name));
    assert.deepEqual(
      created.toSorted(byName),
      [...SHARED_DIRS, ...HISTORY_DIRS].filter((name) => !before.includes(name)).toSorted(byName),
      "only shared directories were added",
    );
    assert.equal(after.includes(".credentials.json"), false);
    assert.equal(
      await readFile(join(claudeDir, ".claude.json"), "utf8"),
      claudeJson,
      "~/.claude.json is never written",
    );
    assert.equal(await readFile(join(claudeDir, "settings.json"), "utf8"), settingsJson, "settings.json unchanged");
    assert.ok(
      (await readdir(claudeDir)).includes(".device-keys.json"),
      "claude writes its device key in the home directory whatever config directory it is given, which is why the assertions above exclude it and the README says so",
    );
    assert.equal(await readFile(join(claudeDir, "agents", "reviewer.md"), "utf8"), "shared agent\n");
    await rm(claudeDir, { recursive: true, force: true });
  });

  it("names a profile as the first argument, and leaves claude's own arguments alone", async () => {
    await run(["account", "add", "work", "--provider", "anthropic", "--share", "none", "--yes"], env);
    const named = await run(["work", "-p", "hi"], env);
    assert.equal(named.code, 0, named.stderr);
    const got = await capture();
    assert.equal(got.env.CLAUDE_CONFIG_DIR, join(env.ZCLAUDE_HOME, "profiles", "work", "home"));
    assert.deepEqual(got.argv, ["-p", "hi"], "only the profile name is consumed");

    const builtin = await run(["claude", "-p", "plain"], env);
    assert.equal(builtin.code, 0, builtin.stderr);
    assert.equal((await capture()).env.CLAUDE_CONFIG_DIR, undefined, "the built-in name still means the default");

    // `mcp` is one of claude's commands, so it must reach claude untouched.
    // Without a terminal there is no menu, which is what exit 2 says here.
    const passthrough = await run(["mcp", "list"], env);
    assert.equal(passthrough.code, 2);
    assert.match(passthrough.stderr, /No profile selected and no terminal to ask/u);
    const explicit = await run(["--account", "claude", "mcp", "list"], env);
    assert.equal(explicit.code, 0, explicit.stderr);
    assert.deepEqual((await capture()).argv, ["mcp", "list"]);

    assert.match(
      (await run(["account", "add", "mcp", "--provider", "anthropic", "--yes"], env)).stderr,
      /"mcp" is reserved/u,
      "a profile can never shadow one of claude's commands",
    );
    assert.equal((await run(["account", "remove", "work", "--yes"], env)).code, 0);
  });

  it("hands claude its own arguments, including the ones zclaude would otherwise claim", async () => {
    await run(["account", "add", "args", "--provider", "anthropic", "--share", "none", "--yes"], env);

    const resumed = await run(["args", "--resume", "1b4f0e9a-session", "--fork-session"], env);
    assert.equal(resumed.code, 0, resumed.stderr);
    assert.deepEqual((await capture()).argv, ["--resume", "1b4f0e9a-session", "--fork-session"]);

    // The profile name ends zclaude's options: --verbose after it is claude's,
    // and --verbose before it is zclaude's.
    const afterward = await run(["args", "--verbose", "-p", "hi"], env);
    assert.equal(afterward.code, 0, afterward.stderr);
    assert.deepEqual((await capture()).argv, ["--verbose", "-p", "hi"]);

    const beforehand = await run(["--verbose", "args", "-p", "hi"], env);
    assert.equal(beforehand.code, 0, beforehand.stderr);
    assert.deepEqual((await capture()).argv, ["-p", "hi"]);
    assert.match(beforehand.stderr, /Profile: args/u, "zclaude took that one for itself");

    // --settings is claude's flag and repeatable. With no router there is
    // nothing of ours to pass, so claude gets exactly the person's own flag,
    // and the shared settings reach it as the profile's own settings.json.
    await mkdir(join(home.dir, ".claude"), { recursive: true });
    await writeFile(join(home.dir, ".claude", "settings.json"), JSON.stringify({ theme: "dark" }));
    const shared = await run(["account", "add", "sharing", "--provider", "anthropic", "--yes"], env);
    assert.equal(shared.code, 0, shared.stderr);
    const own = await run(["sharing", "--settings", "/tmp/mine.json", "-p", "hi"], env);
    assert.equal(own.code, 0, own.stderr);
    const { argv } = await capture();
    assert.deepEqual(argv, ["--settings", "/tmp/mine.json", "-p", "hi"]);
    const copy = join(env.ZCLAUDE_HOME, "profiles", "sharing", "home", "settings.json");
    assert.equal(JSON.parse(await readFile(copy, "utf8")).theme, "dark");

    for (const name of ["args", "sharing"]) await run(["account", "remove", name, "--yes"], env);
    await rm(join(home.dir, ".claude"), { recursive: true, force: true });
  });

  it("a Z.ai profile with no key stored says so, and doctor names it", async () => {
    const added = await run(["account", "add", "glm", "--provider", "zai", "--share", "none", "--no-login"], env);
    assert.equal(added.code, 0, added.stderr);
    const result = await run(["--account", "glm", "-p", "x"], env);
    assert.equal(result.code, 4);
    assert.match(result.stderr, /Profile "glm" has no Z\.ai key stored/u);
    const doctor = await run(["account", "check"], env);
    assert.equal(doctor.code, 0, doctor.stderr);
    assert.match(doctor.stderr, /glm: no Z\.ai key stored/u);
    assert.equal((await run(["account", "remove", "glm", "--yes"], env)).code, 0);
  });

  it("a Z.ai profile launches on its own key, its own directory and the shared settings", async () => {
    await run(["account", "add", "glm", "--provider", "zai", "--share", "none", "--no-login"], env);
    const root = join(env.ZCLAUDE_HOME, "profiles", "glm");
    // What an interactive `zclaude profile login glm` would leave behind on a
    // machine without a Keychain.
    await writeFile(
      join(root, "zai-credentials.json"),
      JSON.stringify({ version: 1, apiKey: GOOD_KEY, email: "glm@x.y", keyName: "zclaude" }),
      { mode: 0o600 },
    );
    await writeFile(join(root, "zai-profile.json"), JSON.stringify({ version: 1, email: "glm@x.y" }), { mode: 0o600 });

    const result = await run(["--account", "glm", "-p", "hi"], env);
    assert.equal(result.code, 0, result.stderr);
    const got = await capture();
    assert.equal(got.env.ANTHROPIC_AUTH_TOKEN, GOOD_KEY, "the profile's own key");
    assert.equal(got.env.ANTHROPIC_BASE_URL, `${zai.base}/api/anthropic`);
    assert.equal(got.env.CLAUDE_CONFIG_DIR, join(root, "home"));
    assert.equal(got.env.ANTHROPIC_MODEL, "glm-5.3[1m]");
    assert.deepEqual(got.argv, ["-p", "hi"], "sharing nothing means no --settings");
    assert.match(result.stderr, /Launching claude on glm-5\.3/u);

    const shown = JSON.parse((await run(["account", "show", "glm", "--json"], env)).stdout);
    assert.equal(shown.zaiKey.source, "file");
    assert.equal(shown.zaiKey.email, "glm@x.y");
    assert.doesNotMatch(JSON.stringify(shown), new RegExp(GOOD_KEY, "u"), "the key is masked everywhere");

    const loggedOut = await run(["account", "logout", "glm"], env);
    assert.match(loggedOut.stderr, /Removed the Z\.ai key for "glm"/u);
    assert.equal((await run(["--account", "glm"], env)).code, 4, "no key, no launch");
    assert.equal((await run(["account", "remove", "glm", "--yes"], env)).code, 0);
  });

  it("forgets a profile's stored key when Z.ai rejects it, and says a sign-in is needed", async () => {
    await run(["account", "add", "stale", "--provider", "zai", "--share", "none", "--no-login"], env);
    const credentials = join(env.ZCLAUDE_HOME, "profiles", "stale", "zai-credentials.json");
    await writeFile(
      credentials,
      JSON.stringify({ version: 1, apiKey: "0123456789abcdef0123.badbadbadbadbadbad", email: "old@x.y" }),
      { mode: 0o600 },
    );
    await writeFile(captureFile, "{}");
    const result = await run(["--account", "stale", "-p", "x"], env);
    assert.equal(result.code, 4);
    assert.match(result.stderr, /The stored Z\.ai key for "stale" was rejected \(HTTP 401/u);
    assert.match(result.stderr, /Run `zclaude account login stale`/u, "the hint names the profile");
    await assert.rejects(readFile(credentials), /ENOENT/u, "a rejected key is not kept");
    assert.equal(await readFile(captureFile, "utf8"), "{}", "claude never started");
    assert.equal((await run(["account", "remove", "stale", "--yes"], env)).code, 0);
  });

  it("self info --json works non-interactively, and the removed commands are gone", async () => {
    const status = await run(["self", "info", "--json"], env);
    assert.equal(status.code, 0, status.stderr);
    const report = JSON.parse(status.stdout);
    assert.equal(report.claude.version, "fake-claude 9.9.9");
    assert.deepEqual(
      report.profiles.map((profile) => [profile.name, profile.provider]),
      [["zai", "zai"]],
    );
    assert.equal("credential" in report, false, "there is no built-in Z.ai key to report");

    // The old top-level words are claude's now, and the router keeps the models listing.
    const models = await run(["router", "models"], env);
    assert.equal(models.code, 0, models.stderr);
    assert.match(models.stdout, /^zai \(live, \d+ models\)$/mu);
    assert.match(models.stdout, /^anthropic \(fallback: /mu);

    for (const removed of ["login", "logout", "switch", "models", "status"]) {
      const result = await run([removed], env);
      assert.equal(result.code, 2, `\`zclaude ${removed}\` is gone and reads as a launch with no terminal`);
    }
  });

  it("self-install installs globally and verifies the command really runs", async () => {
    const fakeBin = join(home.dir, "npm-good");
    const prefixBin = join(fakeBin, "prefix", "bin");
    await mkdir(prefixBin, { recursive: true });
    const npmCapture = join(home.dir, "npm-args.txt");
    // A stand-in npm: "view" fails (not published), "prefix" reports our
    // scratch prefix, and "install" drops a working command into it.
    await writeFile(
      join(fakeBin, "npm"),
      [
        "#!/bin/sh",
        'if [ "$1" = "view" ]; then exit 1; fi',
        `if [ "$1" = "prefix" ]; then echo "${join(fakeBin, "prefix")}"; exit 0; fi`,
        `echo "$*" >> "${npmCapture}"`,
        `printf '#!/bin/sh\\necho "zclaude 9.9.9"\\n' > "${join(prefixBin, "zclaude")}"`,
        `chmod +x "${join(prefixBin, "zclaude")}"`,
        "exit 0",
      ].join("\n"),
    );
    await chmod(join(fakeBin, "npm"), 0o755);
    const result = await run(["self", "install"], { ...env, PATH: `${fakeBin}:${prefixBin}:${process.env.PATH}` });
    assert.equal(result.code, 0, result.stderr);
    assert.equal(
      (await readFile(npmCapture, "utf8")).trim(),
      "install -g https://codeload.github.com/gramini-tech/zclaude/tar.gz/refs/heads/main",
      "installs from the tarball, not the git spec npm cannot prepare",
    );
    assert.match(result.stderr, /zclaude 9\.9\.9 installed/u);
    assert.match(result.stderr, /Run `zclaude` from any directory/u);
  });

  it("prints help and versions", async () => {
    const help = await run(["--help"], env);
    assert.equal(help.code, 0);
    assert.match(help.stdout, /^zclaude \d+\.\d+\.\d+/u);
    const version = await run(["--version"], env);
    assert.match(version.stdout, /claude fake-claude 9\.9\.9/u);
  });
});

// A launch with the router on. The router is a fake listener that answers
// healthz and is recorded in the state file, which is all a launch needs to
// adopt it; the service managers are stubs on PATH, so the launch that finds no
// router asks a stub to start one and never a real launchd or systemd.
describe("end to end with the router", () => {
  let home;
  let router;
  let env;
  let captureFile;
  let stubLog;
  let fakeClaude;
  const routerJson = () => join(env.ZCLAUDE_HOME, "router.json");
  const statePath = () => join(env.ZCLAUDE_HOME, "router", "router.json");
  const capture = async () => JSON.parse(await readFile(captureFile, "utf8"));
  const setRouting = (enabled) =>
    writeFile(routerJson(), JSON.stringify({ version: 2, enabled, anthropic: "sticky" }), "utf8");

  before(async () => {
    home = await tempHome();
    const stubs = join(home.dir, "stubs");
    const bin = join(home.dir, "bin");
    await mkdir(stubs, { recursive: true });
    await mkdir(bin, { recursive: true });
    stubLog = join(home.dir, "service-manager.log");
    for (const name of ["launchctl", "systemctl"]) {
      await writeFile(join(stubs, name), `#!/bin/sh\necho "${name} $@" >> "${stubLog}"\nexit 0\n`);
      await chmod(join(stubs, name), 0o755);
    }
    captureFile = join(home.dir, "capture.json");
    fakeClaude = join(bin, "claude");
    await writeFile(
      fakeClaude,
      [
        "#!/bin/sh",
        'if [ "$1" = "--version" ]; then echo "fake-claude 9.9.9"; exit 0; fi',
        // Records the environment, then behaves like an editor session when it
        // was started as one: says a turn is done and reads until stdin closes.
        `node -e 'require("fs").appendFileSync(process.env.ZC_CAPTURE + ".log", JSON.stringify({ argv: process.argv.slice(1), env: process.env }) + "\\n"); require("fs").writeFileSync(process.env.ZC_CAPTURE, JSON.stringify({ argv: process.argv.slice(1), env: process.env }))' -- "$@"`,
        'case "$*" in *stream-json*) echo \'{"type":"result"}\'; cat > /dev/null;; esac',
        "exit 0",
      ].join("\n"),
    );
    await chmod(fakeClaude, 0o755);
    env = {
      PATH: [stubs, dirname(process.execPath), "/usr/bin", "/bin"].join(delimiter),
      HOME: home.dir,
      ZCLAUDE_HOME: join(home.dir, ".zclaude"),
      ZCLAUDE_NO_KEYCHAIN: "1",
      ZCLAUDE_NO_UPDATE_CHECK: "1",
      ZCLAUDE_NO_BANNER: "1",
      ZCLAUDE_CLAUDE_BIN: fakeClaude,
      ZC_CAPTURE: captureFile,
      NO_COLOR: "1",
    };
    await mkdir(env.ZCLAUDE_HOME, { recursive: true });
    await mkdir(join(env.ZCLAUDE_HOME, "router"), { recursive: true });
    router = createServer((request, response) => {
      response.setHeader("content-type", "application/json");
      response.end(JSON.stringify({ ok: true, port: router.address().port, pid: process.pid, uptimeMs: 1, served: 0 }));
    });
    await new Promise((resolve) => {
      router.listen(0, "127.0.0.1", resolve);
    });
  });
  after(async () => {
    router.close();
    await home.cleanup();
  });

  const recordRouter = () =>
    writeFile(
      statePath(),
      JSON.stringify({ version: 1, pid: process.pid, port: router.address().port, token: "tok-1", host: hostname() }),
    );

  it("a launch with routing on points claude at the router, sends no auth token and adds its two headers", async () => {
    await setRouting(true);
    await recordRouter();
    const result = await run(["--account", "claude", "-p", "hi"], env);
    assert.equal(result.code, 0, result.stderr);
    const got = await capture();
    assert.equal(got.env.ANTHROPIC_BASE_URL, `http://127.0.0.1:${router.address().port}`);
    assert.equal(got.env.ZCLAUDE_ROUTER, String(router.address().port));
    assert.equal(got.env.ENABLE_TOOL_SEARCH, "true");
    assert.equal(got.env.ANTHROPIC_AUTH_TOKEN, undefined, "the session keeps its own login");
    assert.equal(got.env.ANTHROPIC_API_KEY, undefined);
    const headers = got.env.ANTHROPIC_CUSTOM_HEADERS.split("\n");
    assert.ok(headers.includes("x-zclaude-token: tok-1"));
    assert.ok(headers.some((line) => /^x-zclaude-profile: \S+/u.test(line)));
  });

  it("keeps the person's own custom headers from the environment and from their settings, and never a stale x-zclaude one", async () => {
    await mkdir(join(home.dir, ".claude"), { recursive: true });
    await writeFile(
      join(home.dir, ".claude", "settings.json"),
      JSON.stringify({ env: { ANTHROPIC_CUSTOM_HEADERS: "x-from-settings: 2" } }),
    );
    try {
      const result = await run(["--account", "claude", "-p", "hi"], {
        ...env,
        ANTHROPIC_CUSTOM_HEADERS: "x-mine: 1\nx-zclaude-token: spoofed\nx-zclaude-profile: spoofed",
      });
      assert.equal(result.code, 0, result.stderr);
      const headers = (await capture()).env.ANTHROPIC_CUSTOM_HEADERS.split("\n");
      assert.ok(headers.includes("x-mine: 1"));
      assert.ok(headers.includes("x-from-settings: 2"));
      assert.ok(headers.includes("x-zclaude-token: tok-1"));
      assert.equal(headers.filter((line) => /^x-zclaude-token/iu.test(line)).length, 1);
      assert.equal(
        headers.some((line) => /spoofed/u.test(line)),
        false,
      );
    } finally {
      await rm(join(home.dir, ".claude"), { recursive: true, force: true });
    }
  });

  it("a launch with routing off injects nothing and never asks the service manager", async () => {
    await setRouting(false);
    await rm(stubLog, { force: true });
    const result = await run(["--account", "claude", "-p", "hi"], env);
    assert.equal(result.code, 0, result.stderr);
    const got = await capture();
    assert.equal(got.env.ANTHROPIC_BASE_URL, undefined);
    assert.equal(got.env.ANTHROPIC_CUSTOM_HEADERS, undefined);
    assert.equal(got.env.ZCLAUDE_ROUTER, undefined);
    assert.equal(await readFile(stubLog, "utf8").catch(() => ""), "");
  });

  it("with routing on and no router answering it asks the service to start one, then warns and launches unrouted", async () => {
    await setRouting(true);
    await rm(statePath(), { force: true });
    await rm(stubLog, { force: true });
    const result = await run(["--account", "claude", "-p", "hi"], env);
    assert.equal(result.code, 0, result.stderr);
    assert.match(result.stderr, /router is not answering/u);
    const got = await capture();
    assert.equal(got.env.ANTHROPIC_BASE_URL, undefined, "no private router was started in its place");
    // Loaded again rather than only kickstarted: a booted-out agent cannot be kickstarted.
    assert.match(await readFile(stubLog, "utf8"), /(launchctl bootstrap|systemctl --user enable --now)/u);
  });

  it("an editor session started with routing off is handed over once routing is turned on", async () => {
    await setRouting(false);
    await rm(`${captureFile}.log`, { force: true });
    const child = spawn(
      process.execPath,
      [BIN, "exec", "--wrapper", "--", fakeClaude, "--output-format", "stream-json"],
      { env, stdio: ["pipe", "pipe", "pipe"] },
    );
    const exited = new Promise((resolve) => {
      child.on("exit", (code) => resolve(code));
    });
    child.stdout.resume();
    child.stderr.resume();
    // Wait for claude to have started, then toggle routing the way `router on` does.
    for (let tries = 0; tries < 100 && !(await readFile(`${captureFile}.log`, "utf8").catch(() => "")); tries += 1) {
      await sleep(50);
    }
    const started = JSON.parse((await readFile(`${captureFile}.log`, "utf8")).split("\n", 1)[0]);
    assert.equal(started.env.ANTHROPIC_BASE_URL, undefined);
    await setRouting(true);
    const timer = setTimeout(() => child.kill("SIGKILL"), 20_000);
    const code = await exited;
    clearTimeout(timer);
    assert.equal(code, 0, "claude's stdin was closed at a turn boundary, so it ended cleanly rather than being killed");
  });
});
