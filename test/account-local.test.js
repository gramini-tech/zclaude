// A model server of your own (provider `vllm`) is never the account a session
// runs on. The real binary refuses to launch on it, to make it the active
// account, to pin a folder to it and to sign it in or out; the shims' exec
// passes over it; the launch menu does not offer it.
//
// The server is a fake vLLM on 127.0.0.1; `claude` is a script that records
// how it was called.

import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { createServer } from "node:http";
import { chmod, mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { after, before, describe, it } from "node:test";

import { isolatedEnv, tempHome } from "./helpers.js";

const BIN = fileURLToPath(new URL("../bin/zclaude.js", import.meta.url));
/** The refusal as the binary prints it: the reason on one line, what the server is for on the next. */
function refusal(name, what) {
  return [
    new RegExp(`^✗ "${name}" is a local model server, so it cannot ${what}\\.$`, "mu"),
    /^! It answers sonnet- and haiku-class work for your sessions through the router \(`zclaude router on`\); the main agent stays on Claude\.$/mu,
  ];
}

/** Run zclaude; answers { code, stdout, stderr } whatever it exits with. */
function runZclaude(args, env, { cwd } = {}) {
  return new Promise((resolve) => {
    execFile(
      process.execPath,
      [BIN, ...args],
      { env, cwd, encoding: "utf8", timeout: 30_000, maxBuffer: 16 * 1024 * 1024 },
      (error, stdout, stderr) => resolve({ code: error?.code ?? 0, stdout, stderr }),
    );
  });
}

function hasScript() {
  return process.platform === "darwin";
}

/**
 * Run zclaude in a pty (macOS `script`). `keys` is a list of [delayMs, text]
 * to type; the terminal's content ends up in `log`.
 */
function runInPty({ args, env, keys, log, cwd }) {
  const typing = [...keys, [1500, ""]]
    .map(([delay, text]) => {
      const octal = [...text].map((ch) => `\\${ch.codePointAt(0).toString(8).padStart(3, "0")}`).join("");
      return `sleep ${(delay / 1000).toFixed(2)}; printf '%b' '${octal}'`;
    })
    .join("; ");
  const quoted = [process.execPath, BIN, ...args].map((part) => `'${part.replaceAll("'", `'"'"'`)}'`).join(" ");
  const command = `( ${typing} ) | script -q '${log}' ${quoted} >/dev/null 2>&1`;
  return new Promise((resolve) => {
    const child = spawn("bash", ["-c", command], { env, cwd, stdio: "ignore", detached: true });
    const killer = setTimeout(() => {
      try {
        process.kill(-child.pid, "SIGKILL");
      } catch {
        // already gone
      }
    }, 30_000);
    child.on("exit", (code) => {
      clearTimeout(killer);
      resolve(code);
    });
  });
}

const ANSI = new RegExp(`${String.fromCodePoint(27)}\\[[0-9;?]*[a-zA-Z]`, "gu");
const clean = (text) => text.replaceAll("\r", "").replaceAll(ANSI, "");

describe("a model server is never an account", () => {
  let home;
  let env;
  let server;
  let capture;
  const calls = async () =>
    (await readFile(capture, "utf8").catch(() => ""))
      .trim()
      .split("\n")
      .filter(Boolean)
      .map((line) => JSON.parse(line));
  const accounts = async () => JSON.parse((await runZclaude(["use", "--json"], env, { cwd: home.dir })).stdout);
  const registry = async () => JSON.parse(await readFile(join(env.ZCLAUDE_HOME, "profiles.json"), "utf8"));

  before(async () => {
    home = await tempHome();
    // A vLLM with one model, which parses tool calls.
    server = createServer((request, response) => {
      request.on("data", () => {});
      request.on("end", () => {
        response.writeHead(200, { "Content-Type": "application/json" });
        response.end(
          JSON.stringify(
            request.url === "/v1/models"
              ? { object: "list", data: [{ id: "qwen3.6-35b-a3b", max_model_len: 131_072 }] }
              : {
                  id: "chatcmpl-1",
                  type: "message",
                  role: "assistant",
                  content: [{ type: "tool_use", id: "call-1", name: "read_file", input: { path: "/etc/hostname" } }],
                  stop_reason: "tool_use",
                },
          ),
        );
      });
    });
    await new Promise((resolve) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    const url = `http://127.0.0.1:${server.address().port}`;

    const fakeBin = join(home.dir, "fakebin");
    await mkdir(fakeBin, { recursive: true });
    capture = join(home.dir, "calls.jsonl");
    // Stands in for claude: records how it was called and exits 0.
    await writeFile(
      join(fakeBin, "claude"),
      [
        "#!/bin/sh",
        'if [ "$1" = "--version" ]; then echo "fake-claude 9.9.9"; exit 0; fi',
        `node -e 'require("fs").appendFileSync(process.env.ZC_CAPTURE, JSON.stringify({ argv: process.argv.slice(1), configDir: process.env.CLAUDE_CONFIG_DIR ?? null, profile: process.env.ZCLAUDE_PROFILE ?? null }) + "\\n")' -- "$@"`,
        "exit 0",
      ].join("\n"),
    );
    await chmod(join(fakeBin, "claude"), 0o755);
    env = {
      ...isolatedEnv(home.dir, {
        NO_COLOR: "1",
        ZCLAUDE_NO_LOG: "1",
        ZCLAUDE_NO_UPDATE_CHECK: "1",
        ZC_CAPTURE: capture,
      }),
      PATH: [fakeBin, join(process.execPath, ".."), "/usr/bin", "/bin"].join(":"),
    };
    const run = (args) => runZclaude(args, env, { cwd: home.dir });
    const account = await run(["account", "add", "mlbox", "--provider", "vllm", "--url", url]);
    assert.equal(account.code, 0, account.stderr);
    const work = await run(["account", "add", "work", "--provider", "anthropic", "--share", "all", "--no-login"]);
    assert.equal(work.code, 0, work.stderr);
    await writeFile(capture, "");
  });
  after(async () => {
    await new Promise((resolve) => {
      server.close(resolve);
    });
    await home.cleanup();
  });

  it("is registered as a model server, beside an ordinary account", async () => {
    const { profiles } = await registry();
    assert.equal(profiles.mlbox.provider, "vllm");
    assert.equal(profiles.mlbox.dir, null);
    assert.deepEqual(profiles.mlbox.model, { id: "qwen3.6-35b-a3b", contextWindow: 131_072, tools: true });
    assert.equal(profiles.work.provider, "anthropic");
  });

  it("refuses to launch on it, by name or by --account, and starts no claude", async () => {
    for (const args of [["mlbox"], ["--account", "mlbox", "--", "-p", "hi"], ["--account=mlbox"]]) {
      const refused = await runZclaude(args, env, { cwd: home.dir });
      assert.equal(refused.code, 2, `${args.join(" ")}: exit 2\n${refused.stderr}`);
      for (const line of refusal("mlbox", "run a session")) assert.match(refused.stderr, line);
      assert.equal(refused.stdout, "", "nothing reaches stdout");
    }
    assert.match((await runZclaude(["mlbox"], env, { cwd: home.dir })).stderr, /"mlbox" is a local model server/u);
    assert.deepEqual(await calls(), [], "claude was not started");
    // An account beside it still launches, which is what makes the refusal above mean something.
    const launched = await runZclaude(["work", "--", "--after-work"], env, { cwd: home.dir });
    assert.equal(launched.code, 0, launched.stderr);
    assert.deepEqual(await calls(), [
      { argv: ["--after-work"], configDir: join(env.ZCLAUDE_HOME, "profiles", "work", "home"), profile: null },
    ]);
    await writeFile(capture, "");
  });

  it("refuses to make it the account sessions start on, or a folder's, and changes nothing", async () => {
    for (const args of [
      ["use", "mlbox"],
      ["use", "mlbox", "--json"],
    ]) {
      const refused = await runZclaude(args, env, { cwd: home.dir });
      assert.equal(refused.code, 2, `${args.join(" ")}: exit 2\n${refused.stderr}`);
      for (const line of refusal("mlbox", "be the account sessions start on")) assert.match(refused.stderr, line);
      assert.equal(refused.stdout, "", "nothing is printed as JSON either");
    }
    for (const args of [
      ["pin", "mlbox"],
      ["pin", "mlbox", "--dir", home.dir],
    ]) {
      const refused = await runZclaude(args, env, { cwd: home.dir });
      assert.equal(refused.code, 2, `${args.join(" ")}: exit 2\n${refused.stderr}`);
      for (const line of refusal("mlbox", "be a folder's account")) assert.match(refused.stderr, line);
    }
    const state = await accounts();
    assert.equal(state.active, "claude", "the active account is untouched");
    assert.deepEqual(state.pins, {}, "no folder was pinned");

    // A name that is nothing at all is a different refusal, and the server is not among the accounts it lists.
    const unknown = await runZclaude(["use", "nope"], env, { cwd: home.dir });
    assert.equal(unknown.code, 2);
    assert.match(unknown.stderr, /There is no account called "nope"\./u);
    assert.equal(
      unknown.stderr.match(/One of: (.*)\./u)?.[1],
      "auto, claude, work",
      "the server is not offered as an account",
    );
  });

  it("refuses to sign it in or out, bind it, or open a shell or an environment on it", async () => {
    const refused = [
      ["login", "be signed in to; it has no login"],
      ["logout", "be signed out; it has no login"],
      ["rebind", "be bound to an account"],
      ["shell", "run a session"],
      ["env", "run a session"],
    ];
    for (const [sub, what] of refused) {
      const result = await runZclaude(["account", sub, "mlbox"], env, { cwd: home.dir });
      assert.equal(result.code, 2, `account ${sub}: exit 2\n${result.stderr}`);
      for (const line of refusal("mlbox", what)) assert.match(result.stderr, line);
      assert.equal(result.stdout, "", `account ${sub} prints no export lines`);
    }
    assert.deepEqual(await calls(), [], "claude auth was never run, and no shell was opened");
    assert.equal((await registry()).profiles.mlbox.account, null, "it was bound to no account");
  });

  it("is passed over by exec when it is the active account, which falls back to the default login", async () => {
    await writeFile(
      join(env.ZCLAUDE_HOME, "accounts.json"),
      JSON.stringify({ active: "mlbox", since: new Date().toISOString(), pins: {} }),
    );
    await writeFile(capture, "");
    const done = await runZclaude(["exec", "--", "-p", "hi"], env, { cwd: home.dir });
    assert.equal(done.code, 0, done.stderr);
    assert.match(done.stderr, /the active account "mlbox" no longer exists; starting your default login\./u);
    assert.equal(done.stdout, "", "exec puts nothing on stdout but claude's own");
    assert.deepEqual(
      await calls(),
      [{ argv: ["-p", "hi"], configDir: null, profile: null }],
      "claude starts on the default login, with no profile named",
    );
  });

  it("is shown and listed as what it is, and removable without touching a directory", async () => {
    const shown = await runZclaude(["account", "show", "mlbox"], env, { cwd: home.dir });
    assert.equal(shown.code, 0, shown.stderr);
    assert.match(shown.stdout, /provider\s+local model server \(load balancing only: never a session's account\)/u);
    const listed = JSON.parse((await runZclaude(["account", "list", "--json"], env, { cwd: home.dir })).stdout);
    assert.equal(listed.find((row) => row.name === "mlbox").primary, false);
    assert.equal(
      Object.hasOwn(
        listed.find((row) => row.name === "work"),
        "primary",
      ),
      false,
    );

    const needsYes = await runZclaude(["account", "remove", "mlbox"], env, { cwd: home.dir });
    assert.equal(needsYes.code, 2);
    assert.match(needsYes.stderr, /Removing a profile without a terminal needs --yes\./u);
    const removed = await runZclaude(["account", "remove", "mlbox", "--yes"], env, { cwd: home.dir });
    assert.equal(removed.code, 0, removed.stderr);
    assert.match(removed.stderr, /^✓ Removed "mlbox"\.$/mu, "no directory is named: nothing was deleted from disk");
    assert.equal((await registry()).profiles.mlbox, undefined);
    assert.ok((await registry()).profiles.work, "the account beside it stands");
    await assert.rejects(readFile(join(env.ZCLAUDE_HOME, "profiles", "mlbox")), "no directory was ever made for it");
  });
});

describe("a model server at a terminal (pseudo-terminal)", { skip: !hasScript() && "needs macOS script(1)" }, () => {
  let home;
  let env;
  let capture;
  let ptyEnv;
  const registry = async () => JSON.parse(await readFile(join(env.ZCLAUDE_HOME, "profiles.json"), "utf8"));

  before(async () => {
    home = await tempHome();
    const bin = join(home.dir, "bin");
    await mkdir(bin, { recursive: true });
    capture = join(home.dir, "ran.txt");
    await writeFile(join(bin, "claude"), `#!/bin/sh\necho "ran $*" > "${capture}"\n`);
    await chmod(join(bin, "claude"), 0o755);
    // The CLI refuses without a `claude` to run, so the fake one is named here too.
    env = isolatedEnv(home.dir, {
      ZCLAUDE_NO_UPDATE_CHECK: "1",
      NO_COLOR: "1",
      ZCLAUDE_NO_LOG: "1",
      ZCLAUDE_CLAUDE_BIN: join(bin, "claude"),
    });
    await runZclaude(["account", "add", "work", "--provider", "anthropic", "--no-login", "--yes"], env, {
      cwd: home.dir,
    });
    ptyEnv = {
      ...env,
      PATH: process.env.PATH,
      TERM: "xterm-256color",
      ZCLAUDE_CLAUDE_BIN: join(bin, "claude"),
      ZCLAUDE_NO_BANNER: "1",
      ZCLAUDE_NO_USAGE: "1",
    };
  });
  after(() => home.cleanup());

  it("is not offered by the launch menu", async () => {
    const { putRegistered } = await import("../src/profiles/registry.js");
    await putRegistered(
      {
        name: "mlbox",
        provider: "vllm",
        url: "http://127.0.0.1:8003",
        network: "lan",
        model: { id: "qwen" },
        equivalent: "sonnet",
      },
      env,
    );
    const log = join(home.dir, "menu.log");
    const code = await runInPty({
      args: ["--", "--menu-check"],
      env: ptyEnv,
      keys: [[2500, String.fromCodePoint(3)]],
      log,
      cwd: home.dir,
    });
    const out = clean(await readFile(log, "utf8"));
    assert.equal(code, 130, out.slice(-400));
    assert.match(out, /What do you want to launch\?/u);
    assert.match(out, /work/u, "the account beside it is on the list");
    assert.doesNotMatch(out, /mlbox/u, "the model server is not");
    assert.doesNotMatch(out, /model server/u);
    assert.equal(await readFile(capture, "utf8").catch(() => ""), "", "nothing was launched");
  });

  it("is added through the wizard: asked for the server, the model and the class", async () => {
    const requestListener = (request, response) => {
      request.on("data", () => {});
      request.on("end", () => {
        response.writeHead(200, { "Content-Type": "application/json" });
        response.end(
          JSON.stringify(
            request.url === "/v1/models"
              ? { object: "list", data: [{ id: "spark-a", max_model_len: 65_536 }, { id: "spark-b" }] }
              : { content: [{ type: "text", text: "done" }] },
          ),
        );
      });
    };
    const server = createServer(requestListener);
    await new Promise((resolve) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    const url = `http://127.0.0.1:${server.address().port}`;
    try {
      const log = join(home.dir, "add-server.log");
      const down = `${String.fromCodePoint(27)}[B`;
      const code = await runInPty({
        args: ["account", "add"],
        env: ptyEnv,
        cwd: home.dir,
        keys: [
          [2000, "spark\r"], // name
          [1500, `${down}${down}\r`], // provider: a model server of your own
          [1800, `${url}\r`], // its base URL
          [2000, "\r"], // the server hosts several models: the first one
          [1800, "\r"], // the class: sonnet, the default
        ],
        log,
      });
      const out = clean(await readFile(log, "utf8"));
      assert.equal(code, 0, out.slice(-800));
      assert.match(out, /What is this profile\?/u);
      assert.match(out, /A model server of your own \(vLLM\)/u);
      assert.match(out, /Its base URL/u);
      assert.match(out, /The server hosts several models\. Which one is this profile for\?/u);
      assert.match(out, /spark-b/u, "both models are offered");
      assert.match(out, /Which Claude class can spark-a stand in for\?/u);
      assert.match(out, /Added "spark": a local \(this machine\) model server\./u);
      assert.match(out, /spark-a as sonnet \(65536 tokens, no tools\)/u);
      assert.deepEqual((await registry()).profiles.spark, {
        name: "spark",
        provider: "vllm",
        dir: null,
        share: { config: false, history: false },
        url,
        network: "machine",
        model: { id: "spark-a", contextWindow: 65_536, tools: false },
        equivalent: "sonnet",
        createdAt: (await registry()).profiles.spark.createdAt,
        account: null,
      });
    } finally {
      await new Promise((resolve) => {
        server.close(resolve);
      });
    }
  });

  it("asks before removing it, saying the server itself is not touched", async () => {
    const log = join(home.dir, "remove-server.log");
    const code = await runInPty({
      args: ["account", "remove", "spark"],
      env: ptyEnv,
      cwd: home.dir,
      keys: [[2500, "\r"]],
      log,
    });
    const out = clean(await readFile(log, "utf8"));
    assert.equal(code, 130, out.slice(-400));
    assert.match(out, /Remove "spark"\?/u);
    assert.match(out, /router stops sending work to/u);
    // A narrow terminal wraps the question mid-word.
    assert.match(out, /router stops sending work to http:\/\/127\.0\.0\.1:\d+; the s\s*erver itself is not touched\./u);
    assert.doesNotMatch(out, /deletes its login/u, "it has no login and no directory to speak of");
    assert.ok((await registry()).profiles.spark, "the default answer keeps it");
  });
});
