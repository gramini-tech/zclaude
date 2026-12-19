// The launch fast path: the table (src/launch-table.js) and the shim that reads
// it (src/global.js terminalShim), run for real against a fake claude.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, realpathSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, it } from "node:test";

import { shimScript, windowsShim } from "../src/global.js";
import { batchTable, invalidateLaunchTable, launchTablePath, shellTable } from "../src/launch-table.js";
import { tempHome } from "./helpers.js";

const posix = process.platform !== "win32";

/** A sandbox: a fake claude that prints what it was given, a fake node that marks the slow path, and folders. */
async function sandbox() {
  const home = await tempHome();
  const root = realpathSync(home.dir);
  for (const dir of ["bin", "work/proj/sub", "other"]) mkdirSync(join(root, dir), { recursive: true });
  const script = (name, body) => {
    const path = join(root, name);
    writeFileSync(path, `#!/bin/sh\n${body}\n`);
    chmodSync(path, 0o755);
    return path;
  };
  const claude = script(
    "fake-claude",
    'printf "CONFIG=%s BASE=%s DEPTH=%s HEADERS=%s FOO=%s ARGS=%s\\n" "${CLAUDE_CONFIG_DIR:-default}" "${ANTHROPIC_BASE_URL:-none}" "$ZCLAUDE_EXEC_DEPTH" "$ANTHROPIC_CUSTOM_HEADERS" "$FOO" "$*"',
  );
  const node = script("fake-node", 'echo "SLOW $*"');
  const table = join(root, "launch.env");
  const shim = join(root, "bin", "claude");
  writeFileSync(shim, shimScript({ wrapper: false, node, entry: "/etc/hosts", runner: "/bin/false", table }));
  chmodSync(shim, 0o755);
  const input = (over = {}) => ({
    claude,
    active: "gramini",
    autoPick: { name: "hoomanely", at: Date.now() },
    pins: [
      { dir: join(root, "work"), account: "gramini" },
      { dir: join(root, "work/proj"), account: "hoomanely" },
      { dir: join(root, "other"), account: "claude" },
    ],
    profiles: [
      { name: "gramini", dir: "/p/gramini/home", settings: null },
      { name: "hoomanely", dir: "/p/hoo'manely home", settings: "/p/inject.json" },
    ],
    router: null,
    extra: { FOO: "bar baz", "BAD NAME": "x" },
    ...over,
  });
  const run = (cwd, args = [], env = {}) =>
    execFileSync(shim, args, {
      cwd: join(root, cwd),
      encoding: "utf8",
      env: { PATH: "/usr/bin:/bin", HOME: root, ...env },
    }).trim();
  return { home, root, table, input, run };
}

describe("the launch fast path", { skip: !posix && "POSIX shells only" }, () => {
  it("starts claude on the deepest pin's profile, with its settings file, the user's extras and the arguments intact", async () => {
    const box = await sandbox();
    try {
      writeFileSync(box.table, shellTable(box.input()));
      assert.equal(
        box.run("work", ["-p", "hi there"]),
        "CONFIG=/p/gramini/home BASE=none DEPTH=1 HEADERS= FOO=bar baz ARGS=-p hi there",
      );
      assert.equal(
        box.run("work/proj/sub", ["--x"]),
        "CONFIG=/p/hoo'manely home BASE=none DEPTH=1 HEADERS= FOO=bar baz ARGS=--settings /p/inject.json --x",
      );
      assert.equal(
        box.run("other"),
        "CONFIG=default BASE=none DEPTH=1 HEADERS= FOO=bar baz ARGS=",
        "a default-login pin",
      );
      assert.match(box.run("."), /^CONFIG=\/p\/gramini\/home /u, "outside every pin: the active account");
    } finally {
      await box.home.cleanup();
    }
  });

  it("leaves an inherited config directory alone, as zclaude exec does", async () => {
    const box = await sandbox();
    try {
      writeFileSync(box.table, shellTable(box.input()));
      assert.match(box.run("work", [], { CLAUDE_CONFIG_DIR: "/keep" }), /^CONFIG=\/keep BASE=none DEPTH= /u);
    } finally {
      await box.home.cleanup();
    }
  });

  it("routes through a live router with the profile's own header, and takes the Node path for a dead one", async () => {
    const box = await sandbox();
    try {
      const router = { url: "http://127.0.0.1:34317", port: "34317", token: "zcr_t", pid: process.pid };
      writeFileSync(box.table, shellTable(box.input({ router, active: "auto" })));
      assert.equal(
        box.run("."),
        "CONFIG=/p/hoo'manely home BASE=http://127.0.0.1:34317 DEPTH=1 HEADERS=x-zclaude-token: zcr_t\nx-zclaude-profile: hoomanely FOO=bar baz ARGS=--settings /p/inject.json",
      );
      writeFileSync(box.table, shellTable(box.input({ router: { ...router, pid: 2_147_483_647 } })));
      assert.equal(box.run(".", ["q"]), "SLOW /etc/hosts exec -- q");
    } finally {
      await box.home.cleanup();
    }
  });

  it("takes the Node path for what only zclaude exec can decide", async () => {
    const box = await sandbox();
    try {
      writeFileSync(box.table, shellTable(box.input()));
      assert.equal(
        box.run(".", ["a"], { ANTHROPIC_CUSTOM_HEADERS: "x: y" }),
        "SLOW /etc/hosts exec -- a",
        "own headers",
      );
      assert.equal(
        box.run(".", ["b"], { ZCLAUDE_EXEC_DEPTH: "1" }),
        "SLOW /etc/hosts exec -- b",
        "a claude inside a claude",
      );
      mkdirSync(join(box.root, "other/.zclaude"));
      writeFileSync(join(box.root, "other/.zclaude/env"), "X=1\n");
      assert.equal(box.run("other", ["c"]), "SLOW /etc/hosts exec -- c", "a project env file");
      writeFileSync(box.table, shellTable(box.input({ active: "auto", autoPick: { name: "hoomanely", at: 0 } })));
      assert.equal(box.run(".", ["d"]), "SLOW /etc/hosts exec -- d", "auto with a stale pick and no router");
      writeFileSync(box.table, shellTable(box.input({ active: "zai-profile" })));
      assert.equal(box.run(".", ["e"]), "SLOW /etc/hosts exec -- e", "a profile the table leaves out");
      writeFileSync(box.table, shellTable(box.input()).replace("ZC_V=1", "ZC_V=2"));
      assert.equal(box.run(".", ["f"]), "SLOW /etc/hosts exec -- f", "another table version");
    } finally {
      await box.home.cleanup();
    }
  });

  it("takes the Node path when the table is gone, and every writer's invalidation removes it", async () => {
    const box = await sandbox();
    try {
      const env = { HOME: box.root, ZCLAUDE_HOME: box.root };
      writeFileSync(launchTablePath(env, "darwin"), shellTable(box.input()));
      await invalidateLaunchTable(env);
      assert.equal(existsSync(launchTablePath(env, "darwin")), false);
      assert.equal(box.run(".", ["g"]), "SLOW /etc/hosts exec -- g");
    } finally {
      await box.home.cleanup();
    }
  });
});

describe("the tables and shims as text", () => {
  it("quotes every value for its shell and leaves out a passthrough name no shell takes", () => {
    const text = shellTable({
      claude: "/c",
      active: "a'b",
      autoPick: null,
      pins: [],
      profiles: [],
      router: null,
      extra: { OK_1: "v", "no good": "x" },
    });
    assert.match(text, /^ZC_ACTIVE='a'\\''b'$/mu);
    assert.match(text, /^export OK_1='v'$/mu);
    assert.doesNotMatch(text, /no good/u);
  });

  it("writes the batch table with pins longest first, matched as folder prefixes, and % doubled", () => {
    const text = batchTable({
      claude: "C:\\c\\claude.exe",
      active: "gramini",
      autoPick: null,
      pins: [
        { dir: "C:\\w", account: "a" },
        { dir: "C:\\w\\100%", account: "b" },
      ],
      profiles: [{ name: "gramini", dir: "C:\\p\\home", settings: null }],
      router: null,
    });
    const pins = text.split("\r\n").filter((line) => line.includes("ZC_PIN="));
    assert.match(pins[1], /%ZC_HERE:~0,10%"=="C:\\w\\100%%\\"/u, "the deeper pin first, % doubled");
    assert.match(pins[2], /%ZC_HERE:~0,5%"=="C:\\w\\"/u);
    assert.match(text, /if \/i "%~2"=="gramini" \( set "ZC_DIR=C:\\p\\home"/u);
  });

  it("gives Windows a fast terminal shim and a Node wrapper", () => {
    const terminal = windowsShim({
      wrapper: false,
      node: "C:\\n\\node.exe",
      entry: "C:\\z\\zclaude.js",
      table: "C:\\h\\launch.cmd",
    });
    assert.match(terminal, /call "%ZC_T%" pin "%CD%"/u);
    assert.match(terminal, /:slow\r\n"C:\\n\\node.exe" "C:\\z\\zclaude.js" exec -- %\*/u);
    const wrapper = windowsShim({ wrapper: true, node: "C:\\n\\node.exe", entry: "C:\\z\\zclaude.js", table: "x" });
    assert.match(wrapper, /exec --wrapper -- %\*/u);
    assert.doesNotMatch(wrapper, /ZC_T/u);
  });
});
