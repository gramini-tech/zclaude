// End to end for account switching: `zclaude use`, `zclaude pin`, `zclaude exec`
// through the real shims, and what a real `zclaude <profile>` launch does to
// the shared settings and directories. Runs bin/zclaude.js and the generated
// shims as child processes against a fake claude that records how it was
// started, in a throwaway HOME. The same ground tmp/smoke.sh covers by hand.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { realpathSync } from "node:fs";
import { chmod, lstat, mkdir, readdir, readFile, readlink, rm, stat, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { after, before, describe, it } from "node:test";

import { tempHome } from "./helpers.js";

const byName = (a, b) => a.localeCompare(b);

const BIN = fileURLToPath(new URL("../bin/zclaude.js", import.meta.url));

function exec(file, args, env, { cwd } = {}) {
  return new Promise((resolve) => {
    execFile(file, args, { env, cwd, encoding: "utf8" }, (error, stdout, stderr) => {
      resolve({ code: error ? error.code : 0, stdout, stderr });
    });
  });
}

describe("account switching, end to end", () => {
  let home;
  let env;
  let fakeBin;
  let shims;
  let captureFile;
  let proj;
  const defaultDir = () => join(home.dir, ".claude");
  const profileHome = (name) => join(home.dir, ".zclaude", "profiles", name, "home");
  const run = (args, extra = {}, options = {}) => exec(process.execPath, [BIN, ...args], { ...env, ...extra }, options);
  /** Run a file with the shims first on PATH, as a terminal that has taken the rc line would. */
  const shimmed = (file, args, extra = {}, options = {}) =>
    exec(file, args, { ...env, PATH: `${shims}:${env.PATH}`, ...extra }, options);
  const settingsOf = async (dir) => JSON.parse(await readFile(join(dir, "settings.json"), "utf8"));
  const capture = async () => JSON.parse(await readFile(captureFile, "utf8"));
  const accounts = async () => JSON.parse(await readFile(join(home.dir, ".zclaude", "accounts.json"), "utf8"));

  before(async () => {
    home = await tempHome();
    fakeBin = join(home.dir, "fakebin");
    // The child's process.cwd() is the real path (macOS temp is under a symlink),
    // and a pin is matched against it as spelled; see the report on --dir.
    await mkdir(join(home.dir, "proj", "sub"), { recursive: true });
    proj = realpathSync(join(home.dir, "proj"));
    await mkdir(fakeBin, { recursive: true });
    captureFile = join(home.dir, "capture.json");
    const fake = join(fakeBin, "claude");
    await writeFile(
      fake,
      [
        "#!/bin/sh",
        'if [ "$1" = "--version" ]; then echo "fake-claude 9.9.9"; exit 0; fi',
        `ZC_SELF="$0" node -e 'require("fs").writeFileSync(process.env.ZC_CAPTURE, JSON.stringify({ argv: process.argv.slice(1), self: process.env.ZC_SELF, cwd: process.cwd(), configDir: process.env.CLAUDE_CONFIG_DIR ?? null, depth: process.env.ZCLAUDE_EXEC_DEPTH ?? null }))' -- "$@"`,
        'exit "${ZC_EXIT:-0}"',
      ].join("\n"),
    );
    await chmod(fake, 0o755);
    await writeFile(join(home.dir, ".zshrc"), "export KEEP=1\n");
    await writeFile(join(home.dir, ".claude.json"), "{}");
    env = {
      PATH: [fakeBin, dirname(process.execPath), "/usr/bin", "/bin"].join(":"),
      HOME: home.dir,
      ZCLAUDE_HOME: join(home.dir, ".zclaude"),
      ZCLAUDE_NO_KEYCHAIN: "1",
      ZCLAUDE_NO_UPDATE_CHECK: "1",
      ZCLAUDE_NO_BANNER: "1",
      ZC_CAPTURE: captureFile,
      NO_COLOR: "1",
    };
    shims = join(home.dir, ".zclaude", "bin");
    await mkdir(defaultDir(), { recursive: true });
    await writeFile(
      join(defaultDir(), "settings.json"),
      JSON.stringify({ model: "opus", env: { FOO: "1", ANTHROPIC_BASE_URL: "http://nope" }, theme: "dark" }),
    );
    const added = await run([
      "account",
      "add",
      "work",
      "--provider",
      "anthropic",
      "--share",
      "all",
      "--no-login",
      "--yes",
    ]);
    assert.equal(added.code, 0, added.stderr);
  });
  after(() => home.cleanup());

  describe("use", () => {
    it("shows the default login as active, with no shims installed", async () => {
      const state = JSON.parse((await run(["use", "--json"])).stdout);
      assert.equal(state.active, "claude");
      assert.deepEqual(state.pins, {});
      assert.equal(state.shims.installed, false);
      const text = await run(["use"]);
      assert.equal(text.code, 0, text.stderr);
      // The view is stdout: where new sessions start, then each part with the command that changes it.
      assert.match(text.stdout, /^New sessions start on your default login$/mu);
      assert.match(text.stdout, /shims +not installed: only `zclaude` launches follow this +→ zclaude setup shims/u);
    });

    it("rejects an unknown account and extra arguments with exit 2, changing nothing", async () => {
      const unknown = await run(["use", "nope"]);
      assert.equal(unknown.code, 2);
      assert.match(unknown.stderr, /no account called "nope"/u);
      assert.match(unknown.stderr, /work/u, "it lists the ones that exist");
      assert.equal((await run(["use", "work", "zai"])).code, 2);
      assert.equal((await run(["use", "--json"])).code, 0);
      assert.equal(JSON.parse((await run(["use", "--json"])).stdout).active, "claude");
    });

    it("`use work` records it, and `use auto` and `use claude` are accepted", async () => {
      const set = await run(["use", "work"]);
      assert.equal(set.code, 0, set.stderr);
      assert.match(set.stderr, /New Claude Code sessions start on "work"/u);
      assert.equal((await accounts()).active, "work");
      assert.equal((await run(["use", "auto"])).code, 0);
      assert.equal((await accounts()).active, "auto");
      assert.equal((await run(["use", "claude"])).code, 0);
      assert.equal((await accounts()).active, "claude");
    });

    it("pin rejects an unknown account with exit 2 and pins and clears a folder", async () => {
      assert.equal((await run(["pin", "nope", "--dir", proj])).code, 2);
      const pinned = JSON.parse((await run(["pin", "claude", "--dir", proj, "--json"])).stdout);
      assert.equal(pinned.account, "claude");
      assert.equal(pinned.dir, proj);
      assert.deepEqual((await accounts()).pins, { [proj]: "claude" });
      assert.equal(JSON.parse((await run(["pin", "--json"])).stdout)[proj], "claude");
      assert.equal((await run(["pin", "work", "--clear", "--dir", proj])).code, 2, "--clear takes no account");
      assert.equal((await run(["pin", "--clear", "--dir", proj])).code, 0);
      assert.deepEqual((await accounts()).pins, {});
    });
  });

  describe("shims and exec", () => {
    before(async () => {
      assert.equal((await run(["use", "work"])).code, 0);
      const installed = await run(["setup", "shims"]);
      assert.equal(installed.code, 0, installed.stderr);
    });

    it("`setup shims` writes both shims and one PATH line into the rc file that exists", async () => {
      assert.deepEqual((await readdir(shims)).toSorted(byName), ["claude", "claude-vscode-wrapper"]);
      const rc = await readFile(join(home.dir, ".zshrc"), "utf8");
      assert.equal(rc.split("\n").filter((line) => line.includes("zclaude: claude follows")).length, 1);
      assert.ok(rc.startsWith("export KEEP=1\n"));
      await assert.rejects(stat(join(home.dir, ".bashrc")), /ENOENT/u);
      await run(["setup", "shims"]);
      assert.equal(
        (await readFile(join(home.dir, ".zshrc"), "utf8"))
          .split("\n")
          .filter((l) => l.includes("zclaude: claude follows")).length,
        1,
        "a second install adds no second line",
      );
    });

    it("a plain `claude` through the shim starts on the active account", async () => {
      const result = await shimmed(join(shims, "claude"), ["-p", "hello world"], {}, { cwd: join(home.dir) });
      assert.equal(result.code, 0, result.stderr);
      const got = await capture();
      assert.equal(got.configDir, profileHome("work"));
      assert.deepEqual(got.argv, ["-p", "hello world"]);
      assert.equal(got.self, join(fakeBin, "claude"), "the real claude ran, not the shim");
      assert.equal(got.depth, "1");
      assert.equal(result.stdout, "", "nothing reaches stdout but claude's own output");
    });

    it("the shim passes claude's exit code through", async () => {
      const result = await shimmed(join(shims, "claude"), ["-p", "x"], { ZC_EXIT: "7" }, { cwd: home.dir });
      assert.equal(result.code, 7);
    });

    it("gives the profile the shared settings: the managed copy exists with private keys filtered", async () => {
      await shimmed(join(shims, "claude"), ["-p", "x"], {}, { cwd: home.dir });
      const copy = await settingsOf(profileHome("work"));
      assert.deepEqual(copy, { model: "opus", env: { FOO: "1" }, theme: "dark" });
      const entry = await lstat(join(profileHome("work"), "settings.json"));
      assert.equal(entry.isSymbolicLink(), false);
    });

    it("a pin to claude makes the default login start with no config directory, inside that folder only", async () => {
      assert.equal((await run(["pin", "claude", "--dir", proj])).code, 0);
      try {
        await shimmed(join(shims, "claude"), ["-p", "y"], {}, { cwd: join(proj, "sub") });
        assert.equal((await capture()).configDir, null, "pinned to the default login");
        await shimmed(join(shims, "claude"), ["-p", "z"], {}, { cwd: home.dir });
        assert.equal((await capture()).configDir, profileHome("work"), "outside the pin the active account holds");
      } finally {
        await run(["pin", "--clear", "--dir", proj]);
      }
    });

    it("the editor wrapper takes its bundled claude path as the first argument and does not pass it on", async () => {
      const bundled = join(home.dir, "bundled-claude");
      await writeFile(bundled, `#!/bin/sh\nexec '${join(fakeBin, "claude")}' "$@"\n`, { mode: 0o755 });
      const result = await exec(
        join(shims, "claude-vscode-wrapper"),
        [bundled, "--output-format", "stream-json"],
        env,
        { cwd: home.dir },
      );
      assert.equal(result.code, 0, result.stderr);
      const got = await capture();
      assert.deepEqual(got.argv, ["--output-format", "stream-json"], "the bundled path is the binary, not an argument");
      assert.equal(got.configDir, profileHome("work"));
      assert.equal(got.self, join(fakeBin, "claude"));
    });

    it("the wrapper keeps a first argument that is not an executable, and never runs a shim as claude", async () => {
      await exec(join(shims, "claude-vscode-wrapper"), ["--output-format", "json"], env, { cwd: home.dir });
      assert.deepEqual((await capture()).argv, ["--output-format", "json"]);
      await exec(join(shims, "claude-vscode-wrapper"), [join(shims, "claude"), "-p", "x"], env, { cwd: home.dir });
      const got = await capture();
      assert.equal(got.self, join(fakeBin, "claude"), "the real claude was found on PATH");
      assert.deepEqual(got.argv, [join(shims, "claude"), "-p", "x"], "the shim path stayed an argument");
    });

    it("an inherited CLAUDE_CONFIG_DIR passes through untouched, whatever is active or pinned", async () => {
      assert.equal((await run(["pin", "claude", "--dir", proj])).code, 0);
      try {
        const result = await shimmed(join(shims, "claude"), ["-p", "z"], { CLAUDE_CONFIG_DIR: "/x/y" }, { cwd: proj });
        assert.equal(result.code, 0, result.stderr);
        const got = await capture();
        assert.equal(got.configDir, "/x/y");
        assert.deepEqual(got.argv, ["-p", "z"]);
        await assert.rejects(stat("/x/y"), /ENOENT/u, "nothing was created there");
        // Outside the pin the active account is "work"; the inherited directory still wins.
        await shimmed(join(shims, "claude"), ["-p", "w"], { CLAUDE_CONFIG_DIR: "/x/y" }, { cwd: home.dir });
        assert.equal((await capture()).configDir, "/x/y");
      } finally {
        await run(["pin", "--clear", "--dir", proj]);
      }
    });

    it("`zclaude claude` with the shims first on PATH still runs the real claude, on the default login", async () => {
      const result = await shimmed(process.execPath, [BIN, "claude", "-p", "d"], {}, { cwd: home.dir });
      assert.equal(result.code, 0, result.stderr);
      const got = await capture();
      assert.equal(got.self, join(fakeBin, "claude"), "the shim directory is never searched");
      assert.equal(got.configDir, null);
      assert.deepEqual(got.argv, ["-p", "d"]);
    });

    it("an account that no longer exists falls back to the default login, with a warning", async () => {
      await writeFile(
        join(home.dir, ".zclaude", "accounts.json"),
        JSON.stringify({ active: "ghost", since: null, pins: {} }),
      );
      try {
        const result = await shimmed(join(shims, "claude"), ["-p", "g"], {}, { cwd: home.dir });
        assert.equal(result.code, 0, result.stderr);
        assert.match(result.stderr, /"ghost" no longer exists/u);
        assert.equal((await capture()).configDir, null);
      } finally {
        await run(["use", "work"]);
      }
    });

    it("`exec` refuses to loop when the shim is set as the real claude", async () => {
      const result = await shimmed(
        join(shims, "claude"),
        ["-p", "loop"],
        { ZCLAUDE_CLAUDE_BIN: join(shims, "claude") },
        { cwd: home.dir },
      );
      assert.notEqual(result.code, 0);
      assert.match(result.stderr, /calling itself/u);
    });

    it("`setup shims --remove` removes the shims and our rc line only", async () => {
      const result = await run(["setup", "shims", "--remove"]);
      assert.equal(result.code, 0, result.stderr);
      assert.deepEqual(await readdir(shims), []);
      assert.equal(await readFile(join(home.dir, ".zshrc"), "utf8"), "export KEEP=1\n");
      await run(["setup", "shims"]);
    });
  });

  describe("sharing through a real launch", () => {
    it("adopts a profile's own copy of a shared directory without losing a file", async () => {
      const own = join(profileHome("work"), "file-history");
      await rm(own, { force: true, recursive: true });
      await mkdir(join(own, "s1"), { recursive: true });
      await writeFile(join(own, "s1", "f"), "kept\n");
      await mkdir(join(defaultDir(), "file-history", "s1"), { recursive: true });
      await writeFile(join(defaultDir(), "file-history", "s1", "g"), "already shared\n");

      const result = await run(["work", "-p", "hi"]);
      assert.equal(result.code, 0, result.stderr);
      const shared = join(defaultDir(), "file-history", "s1");
      assert.equal(await readFile(join(shared, "f"), "utf8"), "kept\n");
      assert.equal(await readFile(join(shared, "g"), "utf8"), "already shared\n");
      assert.equal(await readlink(own), join(defaultDir(), "file-history"));
      assert.equal(await readFile(join(own, "s1", "f"), "utf8"), "kept\n", "reachable from inside the profile");
    });

    it("shares plugins and ide, creating them in the default installation", async () => {
      await run(["work", "-p", "hi"]);
      for (const dir of ["plugins", "ide", "paste-cache", "plans", "tasks", "todos", "session-env"]) {
        const link = await readlink(join(profileHome("work"), dir));
        assert.equal(link, join(defaultDir(), dir), dir);
      }
      assert.equal(await readFile(join(home.dir, ".claude.json"), "utf8"), "{}", "~/.claude.json is never written");
    });

    it("folds a change made inside the profile back into ~/.claude/settings.json, never a private key", async () => {
      await run(["work", "-p", "hi"]);
      const own = join(profileHome("work"), "settings.json");
      const edited = JSON.parse(await readFile(own, "utf8"));
      edited.model = "sonnet";
      edited.env.BAR = "2";
      edited.env.ANTHROPIC_API_KEY = "sk-never";
      delete edited.theme;
      await writeFile(own, JSON.stringify(edited));

      const result = await run(["work", "-p", "hi"]);
      assert.equal(result.code, 0, result.stderr);
      const source = await settingsOf(defaultDir());
      assert.equal(source.model, "sonnet");
      assert.equal(source.env.BAR, "2");
      assert.equal(source.theme, undefined);
      assert.equal(source.env.ANTHROPIC_API_KEY, undefined);
      assert.equal(
        source.env.ANTHROPIC_BASE_URL,
        "http://nope",
        "what the default had and the profile never held stays",
      );
      const copy = JSON.parse(await readFile(own, "utf8"));
      assert.equal(copy.env.ANTHROPIC_API_KEY, undefined);
      assert.equal(copy.model, "sonnet");
    });

    it("every account launched afterwards sees the folded change", async () => {
      assert.equal(
        (await run(["account", "add", "second", "--provider", "anthropic", "--share", "all", "--no-login", "--yes"]))
          .code,
        0,
      );
      assert.equal((await run(["second", "-p", "hi"])).code, 0);
      const copy = await settingsOf(profileHome("second"));
      assert.equal(copy.model, "sonnet");
      assert.equal(copy.env.BAR, "2");
      assert.equal(copy.env.ANTHROPIC_BASE_URL, undefined);
    });
  });
});
