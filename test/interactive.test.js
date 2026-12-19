// Drives the real binary inside a pseudo-terminal (macOS `script`) so the
// inquirer menu is exercised the way a user sees it: keystrokes, Enter, Ctrl-C.

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { chmod, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { after, before, describe, it } from "node:test";

import { createServer } from "node:http";

import { tempHome } from "./helpers.js";

const BIN = fileURLToPath(new URL("../bin/zclaude.js", import.meta.url));

function hasScript() {
  if (process.platform !== "darwin") return false;
  try {
    execFileSync("which", ["script"], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}

/**
 * Run zclaude in a pty. `keys` is a list of [delayMs, text] to type. macOS
 * script(1) rejects sockets on stdin (what Node's "pipe" gives it), so the
 * keystrokes are fed through a bash pipeline instead.
 */
function runInPty({ args, env, keys, log }) {
  const typing = [...keys, [500, ""]]
    .map(([delay, text]) => {
      const octal = [...text].map((ch) => `\\${ch.codePointAt(0).toString(8).padStart(3, "0")}`).join("");
      return `sleep ${(delay / 1000).toFixed(2)}; printf '%b' '${octal}'`;
    })
    .join("; ");
  const quoted = [process.execPath, BIN, ...args].map((part) => `'${part.replaceAll("'", `'"'"'`)}'`).join(" ");
  const command = `( ${typing} ) | script -q '${log}' ${quoted} >/dev/null 2>&1`;
  return new Promise((resolve) => {
    const child = spawn("bash", ["-c", command], { env, stdio: "ignore", detached: true });
    const killer = setTimeout(() => {
      try {
        process.kill(-child.pid, "SIGKILL");
      } catch {
        // already gone
      }
    }, 20_000);
    child.on("exit", (code) => {
      clearTimeout(killer);
      resolve(code);
    });
  });
}

const ANSI = new RegExp(`${String.fromCodePoint(27)}\\[[0-9;?]*[a-zA-Z]`, "gu");
const clean = (text) => text.replaceAll("\r", "").replaceAll(ANSI, "");

describe("interactive (pseudo-terminal)", { skip: !hasScript() && "needs macOS script(1)" }, () => {
  let home;
  let env;
  let capture;
  before(async () => {
    home = await tempHome();
    const bin = join(home.dir, "bin");
    await mkdir(bin, { recursive: true });
    capture = join(home.dir, "ran.txt");
    await writeFile(join(bin, "claude"), `#!/bin/sh\necho "ran $*" > "${capture}"\n`);
    await chmod(join(bin, "claude"), 0o755);
    env = {
      PATH: process.env.PATH,
      HOME: home.dir,
      TERM: "xterm-256color",
      ZCLAUDE_HOME: join(home.dir, ".zclaude"),
      ZCLAUDE_NO_KEYCHAIN: "1",
      ZCLAUDE_CLAUDE_BIN: join(bin, "claude"),
      ZCLAUDE_NO_BANNER: "1",
    };
  });
  after(() => home.cleanup());

  it("shows the menu, Enter picks Claude Code and launches it", async () => {
    const log = join(home.dir, "menu.log");
    const code = await runInPty({ args: ["--", "--from-test"], env, keys: [[1500, "\r"]], log });
    assert.equal(code, 0);
    const out = clean(await readFile(log, "utf8"));
    assert.match(out, /What do you want to launch\?/u);
    assert.match(out, /a add a profile/u, "adding a profile is one key away");
    assert.equal((await readFile(capture, "utf8")).trim(), "ran --from-test");
  });

  it("fills usage in behind a spinner and refreshes on r", async () => {
    const log = join(home.dir, "usage-menu.log");
    // No credentials in this scratch home, so every lookup ends in "sign in to
    // see usage" — which is the point: the list is usable throughout and each
    // row resolves, rather than the menu blocking on the network.
    const code = await runInPty({
      args: ["--", "--usage-menu"],
      env,
      keys: [
        [1200, "r"],
        [1200, "\r"],
      ],
      log,
    });
    const out = clean(await readFile(log, "utf8"));
    assert.equal(code, 0, out.slice(-400));
    assert.match(out, /usage \d\/1/u, "the footer counts the answers in");
    assert.match(out, /r refresh/u);
    assert.match(out, /sign in to see usage/u, "a row says why it has no numbers");
    assert.equal((await readFile(capture, "utf8")).trim(), "ran --usage-menu");
  });

  it("adds a Z.ai profile from a pasted key, then the first launch runs the model wizard", async () => {
    const key = "0123456789abcdef0123.ABCDEFGHIJKLMNOPQRSTUV";
    const zai = createServer((request, response) => {
      response.writeHead(200, { "Content-Type": "application/json" });
      if (request.url === "/api/coding/paas/v4/models") {
        response.end(JSON.stringify({ object: "list", data: [{ id: "glm-5.3" }, { id: "glm-5.3-flash" }] }));
        return;
      }
      response.end(JSON.stringify({ code: 200, data: { level: "pro", limits: [] } }));
    });
    await new Promise((resolve) => {
      zai.listen(0, "127.0.0.1", resolve);
    });
    const zaiEnv = { ...env, ZCLAUDE_BASE_URL: `http://127.0.0.1:${zai.address().port}` };
    try {
      const addLog = join(home.dir, "add-glm.log");
      const added = await runInPty({
        args: ["account", "add", "glm", "--provider", "zai", "--share", "none", "--api-key"],
        env: zaiEnv,
        keys: [[1500, `${key}\r`]],
        log: addLog,
      });
      const addOut = clean(await readFile(addLog, "utf8"));
      assert.equal(added, 0, addOut.slice(-600));
      assert.match(addOut, /Created "glm"/u);
      assert.match(addOut, /stored in file/u);

      const log = join(home.dir, "glm-launch.log");
      await writeFile(capture, "");
      const code = await runInPty({
        args: ["glm"],
        env: zaiEnv,
        keys: [
          [1500, "\r"], // primary model
          [800, "\r"], // subagent model
          [800, "\r"], // fast model
          [800, "\r"], // save as user default
        ],
        log,
      });
      const out = clean(await readFile(log, "utf8"));
      assert.equal(code, 0, out.slice(-600));
      assert.match(out, /Primary model/u);
      assert.match(out, /Saved to .*settings/u);
      assert.equal((await readFile(capture, "utf8")).trim(), "ran");
      assert.match(await readFile(join(env.ZCLAUDE_HOME, "settings"), "utf8"), /ZCLAUDE_MODEL=glm-5\.4\n/u);
    } finally {
      zai.close();
    }
  });

  it("profile add walks the wizard and registers the profile", async () => {
    const log = join(home.dir, "profile-add.log");
    const code = await runInPty({
      args: ["account", "add"],
      env,
      keys: [
        [1500, "work\r"], // name
        [1200, "\r"], // provider: an Anthropic account
        [1000, "\r"], // sharing: settings and history
      ],
      log,
    });
    const out = clean(await readFile(log, "utf8"));
    assert.equal(code, 0, out.slice(-600));
    assert.match(out, /Name for this profile/u);
    assert.match(out, /What does this profile sign in to\?/u);
    assert.match(out, /What should this profile share/u);
    assert.match(out, /Created "work"/u);
    assert.match(out, /Signing in to "work"/u, "adding a profile signs it in, with no extra question");
    const registry = JSON.parse(await readFile(join(env.ZCLAUDE_HOME, "profiles.json"), "utf8"));
    assert.equal(registry.profiles.work.provider, "anthropic");
    assert.deepEqual(registry.profiles.work.share, { config: true, history: true });
  });

  it("signs a profile in from the picker with `s`, then launches it", async () => {
    // The whole point of the key: a row reading "sign in to see usage" is
    // fixable where you are looking at it, rather than by quitting and
    // remembering a subcommand. "work" was created by the test above and has
    // no login, so it is exactly that row.
    const down = `${String.fromCodePoint(27)}[B`;
    const log = join(home.dir, "signin-menu.log");
    await writeFile(capture, "");
    const code = await runInPty({
      args: ["--", "--after-signin"],
      env,
      keys: [
        [1800, down], // off the Auto row...
        [400, down], // ...past the default login, past "glm"...
        [400, down], // ...onto "work"
        [600, "s"],
      ],
      log,
    });
    const out = clean(await readFile(log, "utf8"));
    assert.equal(code, 0, out.slice(-600));
    assert.match(out, /s sign in/u, "the key is offered on the row that needs it");
    assert.match(out, /Signing in to "work"/u, "and pressing it signs that profile in");
    // Signing in is why the row was chosen, so the launch follows without
    // asking again.
    assert.equal((await readFile(capture, "utf8")).trim(), "ran --after-signin");
  });

  it("offers Auto as the first row, and launches whatever it resolves to", async () => {
    // A row rather than a mode: picking Auto is the same kind of choice as
    // picking a profile, and says "whichever has the most room" instead of
    // naming one. Nothing is signed in in this scratch home, so it falls back
    // to the default login rather than refusing.
    const log = join(home.dir, "auto-menu.log");
    await writeFile(capture, "");
    const code = await runInPty({ args: ["--", "--auto-menu"], env, keys: [[1800, "\r"]], log });
    const out = clean(await readFile(log, "utf8"));
    assert.equal(code, 0, out.slice(-500));
    assert.match(out, /Auto/u, "it is on screen and highlighted first");
    assert.equal((await readFile(capture, "utf8")).trim(), "ran --auto-menu");
  });

  it("Ctrl-C part way through the wizard creates nothing", async () => {
    const log = join(home.dir, "profile-cancel.log");
    const code = await runInPty({
      args: ["account", "add"],
      env,
      keys: [
        [1500, "abandoned\r"], // name
        [1200, String.fromCodePoint(3)], // Ctrl-C at the provider question
      ],
      log,
    });
    assert.equal(code, 130, clean(await readFile(log, "utf8")).slice(-400));
    const registry = JSON.parse(await readFile(join(env.ZCLAUDE_HOME, "profiles.json"), "utf8"));
    assert.equal(registry.profiles.abandoned, undefined);
    await assert.rejects(readFile(join(env.ZCLAUDE_HOME, "profiles", "abandoned", "home", ".claude.json")));
  });

  it("Ctrl-C at the remove confirmation keeps the profile", async () => {
    const log = join(home.dir, "profile-remove.log");
    const code = await runInPty({
      args: ["account", "remove", "work"],
      env,
      keys: [[1500, String.fromCodePoint(3)]],
      log,
    });
    const out = clean(await readFile(log, "utf8"));
    assert.equal(code, 130, out.slice(-400));
    assert.match(out, /Remove "work"\?/u);
    assert.match(out, /stays/u, "the prompt says what survives; it wraps in a narrow terminal");
    const registry = JSON.parse(await readFile(join(env.ZCLAUDE_HOME, "profiles.json"), "utf8"));
    assert.ok(registry.profiles.work, "the profile survives a cancelled removal");
  });

  it("asks what to do about a settings env block, and honours both answers", async () => {
    const down = `${String.fromCodePoint(27)}[B`;
    const zai = createServer((request, response) => {
      response.writeHead(200, { "Content-Type": "application/json" });
      if (request.url === "/api/coding/paas/v4/models") {
        response.end(JSON.stringify({ object: "list", data: [{ id: "glm-5.3" }, { id: "glm-5.3-flash" }] }));
        return;
      }
      response.end(JSON.stringify({ code: 200, data: { level: "pro", limits: [] } }));
    });
    await new Promise((resolve) => {
      zai.listen(0, "127.0.0.1", resolve);
    });
    // The Z.ai profile added above: its own config directory holds the user
    // tier Claude Code will read, so that is where the conflict goes.
    const profileHome = join(env.ZCLAUDE_HOME, "profiles", "glm", "home");
    const settings = join(profileHome, "settings.json");
    try {
      await mkdir(profileHome, { recursive: true });
      await writeFile(settings, JSON.stringify({ env: { ANTHROPIC_MODEL: "claude-opus-4" } }));
      await writeFile(capture, "");
      const conflictEnv = {
        ...env,
        ZCLAUDE_BASE_URL: `http://127.0.0.1:${zai.address().port}`,
        ZCLAUDE_MODEL: "glm-5.3",
        ZCLAUDE_SUBAGENT_MODEL: "glm-5.3-flash",
        ZCLAUDE_FAST_MODEL: "glm-5.3-flash",
      };
      const quitLog = join(home.dir, "conflict-quit.log");
      const quit = await runInPty({
        args: ["--account", "glm", "--", "--conflict"],
        env: conflictEnv,
        keys: [[2500, "\r"]], // the default: quit and edit the file
        log: quitLog,
      });
      const quitOut = clean(await readFile(quitLog, "utf8"));
      assert.equal(quit, 130, quitOut.slice(-600));
      assert.match(quitOut, /ANTHROPIC_MODEL: settings\.json has claude-opus-4/u);
      assert.match(quitOut, /What do you want to do\?/u);
      assert.equal(await readFile(capture, "utf8"), "", "claude never started");
      assert.equal(
        JSON.parse(await readFile(settings, "utf8")).env.ANTHROPIC_MODEL,
        "claude-opus-4",
        "zclaude never edits the file it is complaining about",
      );

      const launchLog = join(home.dir, "conflict-launch.log");
      const launched = await runInPty({
        args: ["--account", "glm", "--", "--anyway"],
        env: conflictEnv,
        keys: [[2500, `${down}\r`]], // launch anyway
        log: launchLog,
      });
      assert.equal(launched, 0, clean(await readFile(launchLog, "utf8")).slice(-600));
      assert.equal((await readFile(capture, "utf8")).trim(), "ran --anyway");
    } finally {
      zai.close();
      await rm(settings, { force: true });
    }
  });

  it("exits 130 on Ctrl-C at the menu", async () => {
    const log = join(home.dir, "ctrlc.log");
    const code = await runInPty({ args: ["--", "--never"], env, keys: [[1500, ""]], log });
    assert.equal(code, 130);
  });
});
