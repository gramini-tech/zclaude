import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { chmod, lstat, mkdir, readFile, readdir, stat, symlink, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { delimiter, join } from "node:path";
import { afterEach, beforeEach, describe, it } from "node:test";

import {
  installShims,
  isShim,
  pathWithoutShims,
  shimDir,
  shimScript,
  shimStatus,
  stableNode,
  uninstallShims,
  wrapperPath,
} from "../src/global.js";
import { isolatedEnv, tempHome } from "./helpers.js";

const runShim = (shim, args) =>
  new Promise((resolve, reject) => {
    execFile(shim, args, (error) => {
      if (error) reject(error);
      else resolve();
    });
  });

const byName = (a, b) => a.localeCompare(b);

const MARKER = "# zclaude: claude follows `zclaude use`";

describe("claude shims", () => {
  let home;
  let env;
  beforeEach(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir);
  });
  afterEach(() => home.cleanup());

  const rcText = (name) => readFile(join(home.dir, name), "utf8");
  const countMarkers = (text) => text.split("\n").filter((line) => line.includes(MARKER)).length;

  it("keeps the shims in $ZCLAUDE_HOME/bin", () => {
    assert.equal(shimDir(env), join(home.dir, ".zclaude", "bin"));
    assert.equal(wrapperPath(env), join(shimDir(env), "claude-vscode-wrapper"));
  });

  it("writes an executable terminal shim and an editor wrapper that hand over to `zclaude exec`", async () => {
    const done = await installShims({ env, platform: "linux", node: "/opt/node/bin/node" });
    assert.equal(done.dir, shimDir(env));
    assert.equal(done.wrapper, wrapperPath(env));
    assert.deepEqual((await readdir(done.dir)).toSorted(byName), ["claude", "claude-vscode-wrapper"]);
    for (const name of ["claude", "claude-vscode-wrapper"]) {
      const path = join(done.dir, name);
      assert.equal((await stat(path)).mode & 0o777, 0o755, `${name} is executable`);
      assert.match(await readFile(path, "utf8"), /^#!\/bin\/sh\n/u);
    }
    const terminal = await readFile(join(done.dir, "claude"), "utf8");
    const wrapper = await readFile(join(done.dir, "claude-vscode-wrapper"), "utf8");
    assert.match(terminal, /\$entry" exec -- "\$@"/u);
    assert.doesNotMatch(terminal, /--wrapper/u);
    assert.match(wrapper, /\$entry" exec --wrapper -- "\$@"/u);
    assert.match(terminal, /node='\/opt\/node\/bin\/node'/u, "names the Node that installed it");
    assert.match(terminal, /bin\/zclaude\.js'/u, "and zclaude's own entry file");
  });

  it("on Windows writes batch shims that honour the kill switch, and puts their folder on the user PATH", async () => {
    const asked = [];
    const run = async (command, args) => {
      asked.push([command, ...args].join(" "));
      return { ok: true };
    };
    const done = await installShims({ env, platform: "win32", node: "C:/node/node.exe", run });
    const names = (await readdir(done.dir)).toSorted(byName);
    assert.deepEqual(names, ["claude-vscode-wrapper.cmd", "claude.cmd"]);
    assert.match(await readFile(join(done.dir, "claude.cmd"), "utf8"), /if exist ".*off" goto slow/u);
    assert.ok(
      asked.some((line) => line.startsWith("powershell.exe")),
      "the user PATH is set through PowerShell",
    );
    // Read back as installed, or `zclaude off` records none and `on` restores none.
    assert.equal(shimStatus({ env, platform: "win32" }).installed, true);
    assert.equal(shimStatus({ env, platform: "win32" }).wrapper, join(done.dir, "claude-vscode-wrapper.cmd"));
  });

  it("the shim runs the installing Node on the entry file with the mode and every argument", async () => {
    const dir = join(home.dir, "fake");
    await mkdir(dir, { recursive: true });
    const out = join(dir, "out.txt");
    const node = join(dir, "node");
    await writeFile(node, `#!/bin/sh\nprintf '%s\\n' "$@" > '${out}'\n`, { mode: 0o755 });
    const entry = join(dir, "zclaude.js");
    await writeFile(entry, "");
    const shim = join(dir, "shim");
    await writeFile(shim, shimScript({ wrapper: true, node, entry, runner: "/nonexistent/zclaude" }), { mode: 0o755 });
    await runShim(shim, ["/b/claude", "-p", "it's here"]);
    assert.deepEqual((await readFile(out, "utf8")).trimEnd().split("\n"), [
      entry,
      "exec",
      "--wrapper",
      "--",
      "/b/claude",
      "-p",
      "it's here",
    ]);
  });

  it("the shim falls back to the bash runner when the recorded Node has gone", async () => {
    const dir = join(home.dir, "fake");
    await mkdir(dir, { recursive: true });
    const out = join(dir, "out.txt");
    const runner = join(dir, "zclaude");
    await writeFile(runner, `#!/bin/sh\nprintf '%s\\n' "$@" > '${out}'\n`, { mode: 0o755 });
    const shim = join(dir, "shim");
    await writeFile(
      shim,
      shimScript({ wrapper: false, node: join(dir, "gone"), entry: join(dir, "gone.js"), runner }),
      {
        mode: 0o755,
      },
    );
    await runShim(shim, ["-p", "x"]);
    assert.deepEqual((await readFile(out, "utf8")).trimEnd().split("\n"), ["exec", "--", "-p", "x"]);
  });

  it("puts the shim directory first on PATH in the rc files that exist, once, and only those", async () => {
    await writeFile(join(home.dir, ".zshrc"), "export A=1\n");
    const done = await installShims({ env, platform: "linux" });
    assert.deepEqual(done.rc, [join(home.dir, ".zshrc")]);
    await assert.rejects(stat(join(home.dir, ".bashrc")), /ENOENT/u, "an rc file that did not exist is not created");
    const text = await rcText(".zshrc");
    assert.equal(countMarkers(text), 1);
    assert.match(text, new RegExp(`^export A=1\\nexport PATH="${shimDir(env)}":"\\$PATH" ${MARKER}\\n$`, "u"));
  });

  it("is idempotent: a reinstall leaves one line, in place, and keeps the others", async () => {
    await writeFile(join(home.dir, ".zshrc"), "export A=1\n");
    await writeFile(join(home.dir, ".bashrc"), "no trailing newline");
    await installShims({ env, platform: "linux" });
    const first = [await rcText(".zshrc"), await rcText(".bashrc")];
    await installShims({ env, platform: "linux" });
    await installShims({ env, platform: "linux" });
    assert.deepEqual([await rcText(".zshrc"), await rcText(".bashrc")], first);
    assert.equal(countMarkers(first[0]), 1);
    assert.equal(countMarkers(first[1]), 1);
    assert.match(first[1], /^no trailing newline\nexport PATH=/u, "a missing final newline is supplied, not glued on");
  });

  it("uninstall removes both shims and only our rc line, keeping every other line", async () => {
    await writeFile(join(home.dir, ".zshrc"), "export A=1\nexport PATH=/mine:$PATH\n");
    await writeFile(join(home.dir, ".bashrc"), "# bash\n");
    await installShims({ env, platform: "linux" });
    const done = await uninstallShims({ env });
    assert.deepEqual(done.rc.toSorted(byName), [join(home.dir, ".bashrc"), join(home.dir, ".zshrc")]);
    assert.equal(await rcText(".zshrc"), "export A=1\nexport PATH=/mine:$PATH\n");
    assert.equal(await rcText(".bashrc"), "# bash\n");
    assert.deepEqual(await readdir(shimDir(env)), []);
  });

  it("uninstall is quiet when nothing was installed and leaves untouched rc files alone", async () => {
    await writeFile(join(home.dir, ".zshrc"), "export A=1\n");
    assert.deepEqual(await uninstallShims({ env }), { rc: [], editors: [] });
    assert.equal(await rcText(".zshrc"), "export A=1\n");
  });

  describe("recognising the shims", () => {
    it("isShim is true only for a file inside the shim directory", async () => {
      await installShims({ env, platform: "linux" });
      const dir = shimDir(env);
      assert.equal(isShim(join(dir, "claude"), env), true);
      assert.equal(isShim(wrapperPath(env), env), true);
      assert.equal(isShim(join(home.dir, "bin", "claude"), env), false);
      assert.equal(isShim(join(dir, "sub", "claude"), env), false);
      assert.equal(isShim("", env), false);
      assert.equal(isShim(undefined, env), false);
    });

    it("pathWithoutShims drops the shim directory however it is spelled, and empty entries", () => {
      const dir = shimDir(env);
      const path = ["/usr/bin", dir, "", `${dir}/`, "/bin"].join(delimiter);
      assert.equal(pathWithoutShims(path, env), ["/usr/bin", "/bin"].join(delimiter));
      assert.equal(pathWithoutShims(undefined, env), "");
    });
  });

  describe("stableNode", () => {
    it("picks a PATH symlink that resolves to the same file, so an upgrade of the versioned file cannot strand it", async () => {
      const bin = join(home.dir, "stable-bin");
      await mkdir(bin, { recursive: true });
      await symlink(process.execPath, join(bin, "node"));
      const got = stableNode(process.execPath, { ...env, PATH: bin });
      assert.equal(got, join(bin, "node"));
    });

    it("keeps execPath when nothing resolves to it, or only the shim directory does", async () => {
      // A Node no well-known link points at (a private build, a version manager's copy).
      const own = join(home.dir, "private", "node");
      await mkdir(join(home.dir, "private"), { recursive: true });
      await writeFile(own, "#!/bin/sh\n", { mode: 0o755 });
      assert.equal(stableNode(own, { ...env, PATH: "" }), own);
      const other = join(home.dir, "other");
      await mkdir(other, { recursive: true });
      await writeFile(join(other, "node"), "#!/bin/sh\n", { mode: 0o755 });
      assert.equal(stableNode(own, { ...env, PATH: other }), own);
      await mkdir(shimDir(env), { recursive: true });
      await symlink(own, join(shimDir(env), "node"));
      assert.equal(stableNode(own, { ...env, PATH: shimDir(env) }), own);
    });

    it("finds a well-known link when PATH has none, as under launchd or systemd", () => {
      // The sync unit was written by a process whose PATH lacked /opt/homebrew/bin, and
      // pinned the Cellar path the next `brew upgrade node` deletes.
      const known = ["/opt/homebrew/bin/node", "/usr/local/bin/node", "/usr/bin/node"].find((path) => {
        try {
          return realpathSync(path) === realpathSync(process.execPath);
        } catch {
          return false;
        }
      });
      if (!known) return; // this machine's Node is not behind any of them
      assert.equal(stableNode(realpathSync(process.execPath), { ...env, PATH: "" }), known);
    });

    it("keeps execPath when it cannot be resolved", () => {
      assert.equal(stableNode("/does/not/exist/node", { ...env, PATH: "/usr/bin" }), "/does/not/exist/node");
    });

    it("installShims records the stable path, not the versioned one", async () => {
      const bin = join(home.dir, "stable-bin");
      await mkdir(bin, { recursive: true });
      await symlink(process.execPath, join(bin, "node"));
      await installShims({ env: { ...env, PATH: bin }, platform: "linux" });
      const text = await readFile(join(shimDir(env), "claude"), "utf8");
      assert.match(text, new RegExp(`node='${join(bin, "node")}'`, "u"));
    });
  });

  describe("shimStatus", () => {
    it("reports nothing installed on a clean machine", () => {
      assert.deepEqual(shimStatus({ env }), { installed: false, dir: shimDir(env), wrapper: null, onPath: false });
    });

    it("reports installed but not on PATH until the shell has the directory first", async () => {
      await installShims({ env, platform: "linux" });
      const status = shimStatus({ env });
      assert.equal(status.installed, true);
      assert.equal(status.wrapper, wrapperPath(env));
      assert.equal(status.onPath, false);
    });

    it("onPath is true only when the shim directory comes before another claude", async () => {
      await installShims({ env, platform: "linux" });
      const real = join(home.dir, "real");
      await mkdir(real, { recursive: true });
      await writeFile(join(real, "claude"), "#!/bin/sh\n", { mode: 0o755 });
      await chmod(join(real, "claude"), 0o755);
      assert.equal(shimStatus({ env: { ...env, PATH: [shimDir(env), real].join(delimiter) } }).onPath, true);
      assert.equal(shimStatus({ env: { ...env, PATH: [real, shimDir(env)].join(delimiter) } }).onPath, false);
    });

    it("is not installed when only one of the two shims is there", async () => {
      await installShims({ env, platform: "linux" });
      const { rm } = await import("node:fs/promises");
      await rm(wrapperPath(env));
      const status = shimStatus({ env });
      assert.equal(status.installed, false);
      assert.equal(status.wrapper, null);
      const left = await lstat(join(shimDir(env), "claude"));
      assert.equal(left.isFile(), true);
    });
  });
});
