// The `account`, `setup` and `self` command groups: which word reaches which
// handler. The handlers are the real ones, run in process against a scratch
// home with no editors, no launchd and no network on PATH; the output of each
// is what says which one ran.

import assert from "node:assert/strict";
import { chmod, mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { describe, it } from "node:test";

import { cmdAccountGroup, cmdSelfGroup, cmdSetupGroup } from "../src/command-groups.js";
import { parseArgs } from "../src/cli.js";
import { EXIT } from "../src/errors.js";
import { cmdProfile } from "../src/profile-commands.js";
import { isolatedEnv, tempHome } from "./helpers.js";

async function capture(run) {
  const chunks = { out: "", err: "" };
  const original = { out: process.stdout.write, err: process.stderr.write };
  process.stdout.write = (text) => {
    chunks.out += text;
    return true;
  };
  process.stderr.write = (text) => {
    chunks.err += text;
    return true;
  };
  try {
    const value = await run();
    return { ...chunks, value };
  } finally {
    process.stdout.write = original.out;
    process.stderr.write = original.err;
  }
}

/** The error a call throws, so its exit code and hint can be read. */
async function failure(run) {
  try {
    await run();
  } catch (error) {
    return error;
  }
  assert.fail("expected the command to fail");
  return null;
}

async function withHome(run, { editors = [] } = {}) {
  const home = await tempHome();
  try {
    const bin = join(home.dir, "editors");
    const calls = join(home.dir, "calls.txt");
    await mkdir(bin, { recursive: true });
    for (const name of editors) {
      await writeFile(join(bin, name), `#!/bin/sh\necho "${name} $*" >> "${calls}"\nexit 0\n`);
      await chmod(join(bin, name), 0o755);
    }
    const env = isolatedEnv(home.dir, { PATH: bin, NO_COLOR: "1" });
    return await run({ env, home, editorCalls: () => readFile(calls, "utf8").catch(() => "") });
  } finally {
    await home.cleanup();
  }
}

const context = (env, args, options = {}) => ({ options: { args, ...options }, env, platform: "linux" });
const noDeps = { zaiLogin: async () => EXIT.OK, interactive: false };

describe("zclaude account", () => {
  it("runs the profile handler for list, show and the rest, with the arguments after the subcommand", async () => {
    await withHome(async ({ env }) => {
      const listed = await capture(() => cmdAccountGroup(context(env, ["list"], { json: true }), noDeps));
      assert.ok(Array.isArray(JSON.parse(listed.out)), "list printed the registry as JSON");
      const wrong = await failure(() => cmdAccountGroup(context(env, ["show", "nope"]), noDeps));
      assert.match(wrong.message, /There is no profile named "nope"/u);
    });
  });

  it("`check` is the profile doctor, and `doctor` is no longer a word", async () => {
    await withHome(async ({ env }) => {
      const viaAccount = await capture(() => cmdAccountGroup(context(env, ["check"]), noDeps));
      const direct = await capture(() => cmdProfile(context(env, ["doctor"]), noDeps));
      assert.equal(viaAccount.value, EXIT.OK);
      assert.equal(viaAccount.err, direct.err);
      assert.ok(viaAccount.err.length > 0, "the check says something");
      const old = await failure(() => cmdAccountGroup(context(env, ["doctor"]), noDeps));
      assert.equal(old.exitCode, EXIT.USAGE);
    });
  });

  it("`best` goes to the picker with the rest of the arguments, never to the profile handler", async () => {
    const seen = [];
    const best = async (received) => {
      seen.push(received.options);
      return EXIT.OK;
    };
    await withHome(async ({ env }) => {
      const code = await cmdAccountGroup(context(env, ["best", "extra"], { class: "opus" }), { ...noDeps, best });
      assert.equal(code, EXIT.OK);
    });
    assert.equal(seen.length, 1);
    assert.deepEqual(seen[0].args, ["extra"]);
    assert.equal(seen[0].class, "opus", "its options travel with it");
  });

  it("names the valid subcommands when none or an unknown one is given", async () => {
    await withHome(async ({ env }) => {
      const none = await failure(() => cmdAccountGroup(context(env, []), noDeps));
      assert.equal(none.exitCode, EXIT.USAGE);
      assert.match(none.message, /`zclaude account` needs a subcommand/u);
      for (const word of ["add", "list", "check", "best"]) assert.match(none.hint, new RegExp(`\\b${word}\\b`, "u"));

      const unknown = await failure(() => cmdAccountGroup(context(env, ["frobnicate"]), noDeps));
      assert.equal(unknown.exitCode, EXIT.USAGE);
      assert.match(unknown.message, /`zclaude account frobnicate` is not a command/u);
      assert.match(unknown.hint, /add, list, show, login, logout, rename, remove, rebind, check, shell, env, best/u);
    });
  });
});

describe("zclaude setup", () => {
  it("with no part prints what is in place, for every part, and changes nothing", async () => {
    await withHome(async ({ env, home }) => {
      const result = await capture(() => cmdSetupGroup(context(env, [])));
      assert.equal(result.value, EXIT.OK);
      assert.match(result.out, /^shims\s+not installed\s+zclaude setup shims$/mu);
      assert.match(result.out, /^editor\s+zclaude setup editor$/mu);
      assert.match(result.out, /^renewal\s+zclaude setup renewal$/mu);
      assert.match(result.err, /zclaude router on/u, "points at the router service, which is not a setup part");
      await assert.rejects(readFile(join(home.dir, ".zclaude", "bin", "claude")), /ENOENT/u);
    });
  });

  it("`shims` installs them and `shims --remove` takes them out", async () => {
    await withHome(async ({ env, home }) => {
      const shim = join(home.dir, ".zclaude", "bin", "claude");
      const added = await capture(() => cmdSetupGroup(context(env, ["shims"])));
      assert.match(added.err, /Shims written to/u);
      assert.ok((await readFile(shim, "utf8")).length > 0);
      const status = await capture(() => cmdSetupGroup(context(env, [])));
      assert.match(status.out, /^shims\s+installed/mu);
      const removed = await capture(() => cmdSetupGroup(context(env, ["shims"], { remove: true })));
      assert.match(removed.err, /Shims removed/u);
      await assert.rejects(readFile(shim), /ENOENT/u);
    });
  });

  it("`editor` installs into the editors and `editor --remove` uninstalls from them", async () => {
    await withHome(
      async ({ env, editorCalls }) => {
        await capture(() => cmdSetupGroup(context(env, ["editor"])));
        assert.match(await editorCalls(), /code --install-extension .*zclaude\.vsix --force/u);
        assert.doesNotMatch(await editorCalls(), /--uninstall-extension/u);
        await capture(() => cmdSetupGroup(context(env, ["editor"], { remove: true })));
        assert.match(await editorCalls(), /code --uninstall-extension gramini-labs\.zclaude/u);
      },
      { editors: ["code"] },
    );
  });

  it("`renewal` schedules only when there is something to keep alive, and `--remove` unschedules", async () => {
    await withHome(async ({ env }) => {
      const asked = await capture(() => cmdSetupGroup(context(env, ["renewal"])));
      assert.match(asked.err, /no Anthropic profiles to keep alive yet/u);
      assert.match(asked.err, /zclaude account add/u, "it names the new command for adding one");
      const removed = await capture(() => cmdSetupGroup(context(env, ["renewal"], { remove: true })));
      assert.match(removed.err, /Nothing was scheduled/u);
    });
  });

  it("refuses an unknown part and more than one part", async () => {
    await withHome(async ({ env }) => {
      const unknown = await failure(() => cmdSetupGroup(context(env, ["frobnicate"])));
      assert.equal(unknown.exitCode, EXIT.USAGE);
      assert.match(unknown.message, /`zclaude setup frobnicate` is not a part/u);
      assert.match(unknown.hint, /shims, editor, renewal/u);
      const two = await failure(() => cmdSetupGroup(context(env, ["shims", "editor"])));
      assert.equal(two.exitCode, EXIT.USAGE);
      assert.match(two.message, /one part at a time/u);
    });
  });
});

describe("zclaude self", () => {
  const handlers = () => {
    const calls = [];
    const make = (name) => async (received) => {
      calls.push({ name, args: received.options.args, json: received.options.json });
      return EXIT.OK;
    };
    return {
      calls,
      handlers: Object.fromEntries(["info", "log", "update", "uninstall", "install"].map((name) => [name, make(name)])),
    };
  };

  it("sends each subcommand to its own handler with the arguments after it", async () => {
    await withHome(async ({ env }) => {
      for (const name of ["info", "log", "update", "uninstall", "install"]) {
        const { calls, handlers: stubs } = handlers();
        const code = await cmdSelfGroup(context(env, [name, "rest"], { json: true }), stubs);
        assert.equal(code, EXIT.OK);
        assert.deepEqual(calls, [{ name, args: ["rest"], json: true }], `${name} reached only itself`);
      }
    });
  });

  it("`renew` runs the renewal and is not offered anywhere", async () => {
    await withHome(async ({ env }) => {
      const { calls, handlers: stubs } = handlers();
      const result = await capture(() => cmdSelfGroup(context(env, ["renew"]), stubs));
      assert.equal(result.value, EXIT.OK);
      assert.match(result.err, /No Anthropic profiles to keep alive/u);
      assert.deepEqual(calls, [], "no listed handler ran");

      const unknown = await failure(() => cmdSelfGroup(context(env, ["frobnicate"]), stubs));
      assert.doesNotMatch(unknown.hint, /renew/u, "the hint lists only the public subcommands");
      const none = await failure(() => cmdSelfGroup(context(env, []), stubs));
      assert.doesNotMatch(none.hint, /renew/u);
    });
  });

  it("names the valid subcommands when none or an unknown one is given", async () => {
    await withHome(async ({ env }) => {
      const { calls, handlers: stubs } = handlers();
      const none = await failure(() => cmdSelfGroup(context(env, []), stubs));
      assert.equal(none.exitCode, EXIT.USAGE);
      assert.match(none.message, /`zclaude self` needs a subcommand/u);
      const unknown = await failure(() => cmdSelfGroup(context(env, ["self-update"]), stubs));
      assert.equal(unknown.exitCode, EXIT.USAGE);
      assert.match(unknown.message, /`zclaude self self-update` is not a command/u);
      assert.match(unknown.hint, /info, log, update, uninstall, install/u);
      assert.deepEqual(calls, []);
    });
  });
});

describe("how the command line reaches the groups", () => {
  it("collects the subcommand and its names as arguments, and --remove as a flag", () => {
    assert.deepEqual(parseArgs(["account", "check", "--fix"]), {
      command: "account",
      options: { args: ["check"], fix: true },
      passthrough: [],
    });
    const setup = parseArgs(["setup", "editor", "--remove"]);
    assert.equal(setup.command, "setup");
    assert.deepEqual(setup.options.args, ["editor"]);
    assert.equal(setup.options.remove, true);
    assert.deepEqual(parseArgs(["self", "renew"]).options.args, ["renew"]);
    assert.equal(parseArgs(["usage", "--force"]).command, "usage");
  });

  it("hands the words of the old command line to claude, unchanged", () => {
    for (const old of [
      ["profile", "list"],
      ["pick"],
      ["vscode", "install"],
      ["renew", "run"],
      ["self-update"],
      ["status"],
      ["models"],
      ["add", "work"],
    ]) {
      const parsed = parseArgs(old);
      assert.equal(parsed.command, "launch", `zclaude ${old.join(" ")} is no longer a zclaude command`);
      assert.deepEqual(parsed.passthrough, old);
    }
  });

  it("no longer takes --install or --uninstall after a command", () => {
    assert.throws(() => parseArgs(["use", "--install"]), /Unknown argument/u);
    assert.throws(() => parseArgs(["use", "--uninstall"]), /Unknown argument/u);
  });
});
