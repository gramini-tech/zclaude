// A launch records the account it runs on, by identity, as it starts.
//
// The fake claude waits for the session record the launcher writes beside it
// (the record is written once the child has a pid, so it lands a moment after
// the spawn) and copies it out. What the record says is what `sessions` and the
// busy warning count by: a default login re-signed later must not move it.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { createServer } from "node:http";
import { chmod, mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { after, before, describe, it } from "node:test";

import { startToken } from "../src/sessions/liveness.js";
import { forgetSession, recordSession } from "../src/sessions/store.js";
import { tempHome } from "./helpers.js";

const BIN = fileURLToPath(new URL("../bin/zclaude.js", import.meta.url));
const GOOD_KEY = "0123456789abcdef0123.ABCDEFGHIJKLMNOPQRSTUV";

function run(args, env) {
  return new Promise((resolve) => {
    execFile(process.execPath, [BIN, ...args], { env, encoding: "utf8" }, (error, stdout, stderr) => {
      resolve({ code: error ? error.code : 0, stdout, stderr });
    });
  });
}

describe("a launch records its account", () => {
  let home;
  let env;
  let seen;
  let zai;

  before(async () => {
    home = await tempHome();
    // Just enough of Z.ai for `add` to accept the key.
    zai = createServer((request, response) => {
      response.writeHead(200, { "Content-Type": "application/json" });
      response.end(JSON.stringify({ object: "list", data: [{ id: "glm-5.3" }] }));
    });
    await new Promise((resolve) => {
      zai.listen(0, "127.0.0.1", resolve);
    });
    const bin = join(home.dir, "bin", "claude");
    seen = join(home.dir, "seen.json");
    await mkdir(join(home.dir, "bin"), { recursive: true });
    await writeFile(
      bin,
      [
        "#!/bin/sh",
        'if [ "$1" = "--version" ]; then echo "fake-claude 9.9.9"; exit 0; fi',
        `node -e '
const fs = require("fs");
const dir = process.env.ZCLAUDE_HOME + "/sessions";
for (let i = 0; i < 80; i += 1) {
  const files = fs.existsSync(dir) ? fs.readdirSync(dir).filter((f) => f.endsWith(".json")) : [];
  if (files.length) { fs.copyFileSync(dir + "/" + files[0], process.env.ZC_SEEN); process.exit(0); }
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
}
fs.writeFileSync(process.env.ZC_SEEN, "null");'`,
        "exit 0",
      ].join("\n"),
    );
    await chmod(bin, 0o755);
    env = {
      PATH: process.env.PATH,
      HOME: home.dir,
      ZCLAUDE_HOME: join(home.dir, ".zclaude"),
      ZCLAUDE_NO_KEYCHAIN: "1",
      ZCLAUDE_CLAUDE_BIN: bin,
      ZC_SEEN: seen,
      ZCLAUDE_BASE_URL: `http://127.0.0.1:${zai.address().port}`,
      NO_COLOR: "1",
    };
  });
  after(async () => {
    zai.close();
    await home.cleanup();
  });

  const recorded = async () => JSON.parse(await readFile(seen, "utf8"));
  const identity = (path, accountUuid, organizationUuid) =>
    writeFile(path, JSON.stringify({ oauthAccount: { accountUuid, organizationUuid } }));

  it("files the default login under the account in ~/.claude.json", async () => {
    await identity(join(home.dir, ".claude.json"), "aaaa", "orga");
    const result = await run(["--account", "claude", "-p", "x"], env);
    assert.equal(result.code, 0, result.stderr);
    const record = await recorded();
    assert.equal(record.profile, "claude");
    assert.equal(record.accountKey, "aaaa/orga");
  });

  it("files it as slot:claude when the default login holds no account", async () => {
    await writeFile(join(home.dir, ".claude.json"), "{}");
    const result = await run(["--account", "claude", "-p", "x"], env);
    assert.equal(result.code, 0, result.stderr);
    assert.equal((await recorded()).accountKey, "slot:claude");
  });

  it("files a Z.ai profile as zai:<name>, a pool of its own", async () => {
    const added = await run(["account", "add", "glm", "--provider", "zai", "--share", "none"], {
      ...env,
      ZAI_API_KEY: GOOD_KEY,
    });
    assert.equal(added.code, 0, added.stderr);
    const result = await run(["--account", "glm", "-p", "x"], env);
    assert.equal(result.code, 0, result.stderr);
    assert.equal((await recorded()).accountKey, "zai:glm");
  });
});

// The warning is only given with a terminal, so these run under a pty. Skipped where there is none to be had.
describe("the busy warning compares accounts", () => {
  let home;
  let env;
  let usable = true;

  // Python's pty.fork gives the child a controlling terminal without needing
  // one of our own, which `script` insists on.
  const PTY = [
    "import os, pty, sys",
    "pid, fd = pty.fork()",
    "if pid == 0:",
    "    os.execvp(sys.argv[1], sys.argv[1:])",
    "out = b''",
    "while True:",
    "    try:",
    "        chunk = os.read(fd, 4096)",
    "    except OSError:",
    "        break",
    "    if not chunk:",
    "        break",
    "    out += chunk",
    "_, status = os.waitpid(pid, 0)",
    "sys.stdout.write(out.decode('utf8', 'replace'))",
    "sys.exit(os.waitstatus_to_exitcode(status))",
  ].join("\n");
  const viaPty = (args, runEnv) =>
    new Promise((resolve) => {
      execFile(
        "python3",
        ["-c", PTY, process.execPath, BIN, ...args],
        { env: runEnv, encoding: "utf8", timeout: 20_000 },
        (error, stdout, stderr) => resolve({ code: error ? error.code : 0, out: `${stdout}${stderr}` }),
      );
    });

  before(async () => {
    home = await tempHome();
    const bin = join(home.dir, "bin", "claude");
    await mkdir(join(home.dir, "bin"), { recursive: true });
    await writeFile(bin, '#!/bin/sh\nif [ "$1" = "--version" ]; then echo "fake-claude 9.9.9"; fi\nexit 0\n');
    await chmod(bin, 0o755);
    env = {
      PATH: process.env.PATH,
      HOME: home.dir,
      ZCLAUDE_HOME: join(home.dir, ".zclaude"),
      ZCLAUDE_NO_KEYCHAIN: "1",
      ZCLAUDE_CLAUDE_BIN: bin,
      ZCLAUDE_NO_USAGE: "1",
      NO_COLOR: "1",
      TERM: "dumb",
    };
    const probe = await viaPty(["--version"], env);
    usable = probe.code === 0;
  });
  after(() => home.cleanup());

  const sessionOn = async (profile, accountKey) =>
    recordSession(
      {
        profile,
        account: null,
        accountKey,
        pid: process.pid,
        startToken: await startToken(process.pid),
        configDir: "/x",
        cwd: "/repo",
      },
      { env },
    );
  const signIn = (accountUuid, organizationUuid) =>
    writeFile(join(home.dir, ".claude.json"), JSON.stringify({ oauthAccount: { accountUuid, organizationUuid } }));

  it("warns when another session, under another name, is on the same account", async (t) => {
    if (!usable) {
      t.skip("no pty available");
      return;
    }
    await signIn("aaaa", "orga");
    const other = await sessionOn("work", "aaaa/orga");
    try {
      const result = await viaPty(["--account", "claude", "-p", "x"], env);
      assert.match(result.out, /"claude" already has 1 session running/u);
    } finally {
      await forgetSession(other.id, { env });
    }
  });

  it("is quiet when the session under the same name is on another account", async (t) => {
    if (!usable) {
      t.skip("no pty available");
      return;
    }
    await signIn("bbbb", "orgb");
    const old = await sessionOn("claude", "aaaa/orga");
    try {
      const result = await viaPty(["--account", "claude", "-p", "x"], env);
      assert.doesNotMatch(result.out, /already has/u);
    } finally {
      await forgetSession(old.id, { env });
    }
  });
});
