// The editor hand-over: the relay between an editor panel and claude, which
// ends a session at a turn boundary when its account should change. Unit tests
// drive relay() with a fake child and in-memory pipes; the end-to-end case runs
// the real bin/zclaude.js exec --wrapper against a fake stream-json claude.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { EventEmitter, once } from "node:events";
import { chmod, mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import { fileURLToPath } from "node:url";
import { describe, it } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

import { lineTypes, relay } from "../src/handover.js";
import { tempHome } from "./helpers.js";

const BIN = fileURLToPath(new URL("../bin/zclaude.js", import.meta.url));
const closed = async (child) => (await once(child, "close"))[0];
const USER = '{"type":"user","message":"hi"}\n';
const RESULT = '{"type":"result","subtype":"success"}\n';

/** The types lineTypes reports for the chunks, in order. */
function typesOf(...chunks) {
  const seen = [];
  const feed = lineTypes((type) => {
    seen.push(type);
  });
  for (const chunk of chunks) feed(chunk);
  return seen;
}

describe("lineTypes", () => {
  it("reports the leading type of each line", () => {
    assert.deepEqual(typesOf(`${USER}${RESULT}{"type":"assistant"}\n`), ["user", "result", "assistant"]);
  });

  it("holds a partial line until its newline arrives", () => {
    assert.deepEqual(typesOf('{"type":"us', 'er","m":1}', "\n"), ["user"]);
  });

  it("reads a line split in the middle of the type", () => {
    assert.deepEqual(typesOf('{"ty', 'pe":"res', 'ult"}\n{"type":"user"}\n'), ["result", "user"]);
  });

  it("reports nothing for a line with no newline yet", () => {
    assert.deepEqual(typesOf('{"type":"user"}'), []);
  });

  it("reads only the head of a huge line and still finds its type", () => {
    const huge = `{"type":"user","message":"${"x".repeat(5_000_000)}"}\n`;
    assert.deepEqual(typesOf(huge.slice(0, 100_000), huge.slice(100_000)), ["user"]);
  });

  it("does not take a type out of a huge line's body", () => {
    const body = `{"message":"${"x".repeat(200)}","type":"result"}\n`;
    assert.deepEqual(typesOf(body), []);
  });

  it('ignores lines that do not start with {"type"', () => {
    assert.deepEqual(typesOf('not json\n{"message":"a","type":"user"}\n\n[1]\n  {"x":1}\n'), []);
  });

  it("tolerates whitespace inside the opening", () => {
    assert.deepEqual(typesOf('{ "type" : "user" }\n'), ["user"]);
  });

  it("accepts Buffers as well as strings", () => {
    const seen = [];
    lineTypes((type) => {
      seen.push(type);
    })(Buffer.from(USER));
    assert.deepEqual(seen, ["user"]);
  });

  it("is not confused by a line that follows a long one", () => {
    assert.deepEqual(typesOf(`{"message":"${"y".repeat(500)}"}\n${RESULT}`), ["result"]);
  });
});

/** A fake child: EventEmitter with piped stdin/stdout, a pid and a recorded kill. */
function fakeChild() {
  const child = new EventEmitter();
  child.stdin = new PassThrough();
  child.stdout = new PassThrough();
  child.pid = 4242;
  child.kills = [];
  child.kill = (signal) => {
    child.kills.push(signal);
    return true;
  };
  child.received = "";
  child.stdin.on("data", (chunk) => {
    child.received += chunk.toString();
  });
  child.stdinEnded = false;
  child.stdin.on("end", () => {
    child.stdinEnded = true;
  });
  return child;
}

/** A relay over fake pipes with a hand-driven clock and fast polling. */
function rig({ wanted = async () => true, quietMs = 40, graceMs = 60, pollMs = 5 } = {}) {
  const child = fakeChild();
  const input = new PassThrough();
  const output = new PassThrough();
  const written = [];
  output.on("data", (chunk) => {
    written.push(chunk.toString());
  });
  const control = { clock: 1000, wantedCalls: 0 };
  const state = relay(child, {
    wanted: async () => {
      control.wantedCalls += 1;
      return wanted();
    },
    input,
    output,
    pollMs,
    quietMs,
    graceMs,
    now: () => control.clock,
  });
  const advance = (ms) => {
    control.clock += ms;
  };
  return { child, input, output, written, state, control, advance };
}

describe("relay: pass-through", () => {
  it("carries the editor's bytes to claude and claude's bytes back, unchanged", async () => {
    const { child, input, written } = rig({ wanted: async () => false });
    input.write(USER);
    input.write("not a stream line\n");
    child.stdout.write('{"type":"assistant","x":"é"}\n');
    child.stdout.write("partial");
    child.stdout.write(RESULT);
    await sleep(20);
    assert.equal(child.received, `${USER}not a stream line\n`);
    assert.equal(written.join(""), `{"type":"assistant","x":"é"}\npartial${RESULT}`);
    child.emit("exit", 0);
  });

  it("closes claude's stdin when the editor's input ends", async () => {
    const { child, input } = rig({ wanted: async () => false });
    input.end();
    await sleep(20);
    assert.equal(child.stdinEnded, true);
    child.emit("exit", 0);
  });

  it("marks the session busy after a user line and idle after a result", async () => {
    const { child, input, state } = rig({ wanted: async () => false });
    assert.equal(state.busy, false);
    input.write(USER);
    await sleep(10);
    assert.equal(state.busy, true);
    child.stdout.write(`{"type":"assistant"}\n`);
    await sleep(10);
    assert.equal(state.busy, true);
    child.stdout.write(RESULT);
    await sleep(10);
    assert.equal(state.busy, false);
    child.emit("exit", 0);
  });
});

describe("relay: the hand-over", () => {
  it("ends an idle session, once quiet, by closing claude's stdin", async () => {
    const { child, state, advance } = rig();
    advance(100);
    await sleep(30);
    assert.equal(state.handing, true);
    assert.equal(child.stdinEnded, true);
    assert.deepEqual(child.kills, []);
    child.emit("exit", 0);
  });

  it("does not end a turn in progress even when the account is wanted", async () => {
    const { child, input, state, advance, control } = rig();
    input.write(USER);
    advance(1000);
    await sleep(40);
    assert.equal(state.handing, false);
    assert.equal(child.stdinEnded, false);
    assert.equal(control.wantedCalls, 0, "a busy session is not even asked about");
    child.emit("exit", 0);
  });

  it("ends it after the result once quiet", async () => {
    const { child, input, state, advance } = rig();
    input.write(USER);
    await sleep(10);
    child.stdout.write(RESULT);
    await sleep(10);
    assert.equal(state.handing, false, "not quiet yet");
    advance(100);
    await sleep(30);
    assert.equal(state.handing, true);
    assert.equal(child.stdinEnded, true);
    child.emit("exit", 0);
  });

  it("waits quietMs after claude's last output, background chatter included", async () => {
    const { child, state, advance } = rig({ quietMs: 500 });
    advance(400);
    await sleep(25);
    assert.equal(state.handing, false);
    child.stdout.write('{"type":"system","subtype":"task"}\n');
    await sleep(5);
    advance(400);
    await sleep(25);
    assert.equal(state.handing, false, "output after the result restarted the quiet period");
    advance(200);
    await sleep(25);
    assert.equal(state.handing, true);
    child.emit("exit", 0);
  });

  it("leaves an idle session alone while the account is the right one", async () => {
    const { child, state, advance, control } = rig({ wanted: async () => false });
    advance(10_000);
    await sleep(40);
    assert.equal(state.handing, false);
    assert.ok(control.wantedCalls > 0);
    child.emit("exit", 0);
  });

  it("does not forward input that arrives after the hand-over began", async () => {
    const { child, input, state, advance } = rig();
    advance(100);
    await sleep(30);
    assert.equal(state.handing, true);
    const before = child.received;
    input.write(USER);
    await sleep(10);
    assert.equal(child.received, before);
    assert.equal(state.busy, false);
    child.emit("exit", 0);
  });

  it("sends SIGTERM after graceMs if claude ignores the closed stdin", async () => {
    const { child, advance } = rig({ graceMs: 50 });
    advance(100);
    await sleep(25);
    assert.deepEqual(child.kills, []);
    await sleep(80);
    assert.deepEqual(child.kills, ["SIGTERM"]);
    child.emit("exit", null);
  });

  it("sends no SIGTERM when claude exits within the grace", async () => {
    const { child, advance } = rig({ graceMs: 50 });
    advance(100);
    await sleep(25);
    child.emit("exit", 0);
    await sleep(90);
    assert.deepEqual(child.kills, []);
  });

  it("survives wanted() throwing and keeps relaying", async () => {
    let calls = 0;
    const { child, input, written, state, advance } = rig({
      wanted: async () => {
        calls += 1;
        throw new Error("cannot tell");
      },
    });
    advance(100);
    await sleep(40);
    assert.ok(calls > 1, "asked again after the failure");
    assert.equal(state.handing, false);
    assert.equal(state.checking, false);
    input.write(USER);
    child.stdout.write("still here\n");
    await sleep(15);
    assert.equal(child.received, USER);
    assert.equal(written.join(""), "still here\n");
    child.emit("exit", 0);
  });

  it("does not hand over when the session turned busy while wanted() was thinking", async () => {
    const { child, input, state, advance } = rig({
      wanted: async () => {
        await sleep(40);
        return true;
      },
    });
    advance(100);
    await sleep(15);
    input.write(USER);
    await sleep(60);
    assert.equal(state.handing, false);
    assert.equal(child.stdinEnded, false);
    child.emit("exit", 0);
  });

  it("destroys the editor's input when claude exits, so this process can end", async () => {
    const { child, input } = rig({ wanted: async () => false });
    child.emit("exit", 0);
    await sleep(10);
    assert.equal(input.destroyed, true);
  });
});

// One end-to-end case through the real wrapper: the account is switched while
// a turn is running, the turn finishes and is relayed, and only then does claude
// end, with the next message starting a new process on the new account.
const FAKE_CLAUDE = `
const fs = require("fs");
const out = process.env.SMOKE_OUT;
const say = (s) => fs.appendFileSync(out, "pid=" + process.pid + " cfg=" + (process.env.CLAUDE_CONFIG_DIR ? "set" : "none") + " " + s + "\\n");
say("start " + process.argv.slice(2).join(" "));
process.stdout.write('{"type":"system","subtype":"init"}\\n');
let buf = "";
process.stdin.on("data", (chunk) => {
  buf += chunk;
  let i;
  while ((i = buf.indexOf("\\n")) >= 0) {
    const line = buf.slice(0, i);
    buf = buf.slice(i + 1);
    const type = /"type":"(\\w+)"/.exec(line)?.[1];
    say("got " + type);
    if (type === "user") setTimeout(() => { process.stdout.write('{"type":"assistant","message":"hi"}\\n{"type":"result","subtype":"success"}\\n'); say("result"); }, 1500);
  }
});
process.stdin.on("end", () => { say("stdin EOF"); process.exit(0); });
`;

describe("exec --wrapper, end to end", () => {
  const STREAM = ["--output-format", "stream-json", "--input-format", "stream-json"];

  async function setup() {
    const home = await tempHome();
    const bin = join(home.dir, "bin");
    await mkdir(join(home.dir, ".claude"), { recursive: true });
    await mkdir(bin, { recursive: true });
    await writeFile(join(home.dir, ".claude.json"), "{}");
    await writeFile(join(home.dir, ".claude", "settings.json"), "{}");
    await writeFile(join(bin, "fake.cjs"), FAKE_CLAUDE);
    const claude = join(bin, "claude");
    await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${join(bin, "fake.cjs")}" "$@"\n`);
    await chmod(claude, 0o755);
    const out = join(home.dir, "out.txt");
    const env = {
      PATH: `/usr/bin:/bin:${join(process.execPath, "..")}`,
      HOME: home.dir,
      ZCLAUDE_HOME: join(home.dir, ".zclaude"),
      // Every command but help, version and self refuses while `claude` is not
      // to be found, so the fake one is named.
      ZCLAUDE_CLAUDE_BIN: claude,
      ZCLAUDE_NO_KEYCHAIN: "1",
      ZCLAUDE_NO_UPDATE_CHECK: "1",
      ZCLAUDE_LOG: "off",
      SMOKE_OUT: out,
    };
    return { home, claude, out, env, cwd: home.dir };
  }

  const zclaude = (args, { env, cwd }) =>
    new Promise((resolve) => {
      const child = spawn(process.execPath, [BIN, ...args], { env, cwd });
      let stdout = "";
      let stderr = "";
      child.stdout.on("data", (chunk) => (stdout += chunk));
      child.stderr.on("data", (chunk) => (stderr += chunk));
      child.on("close", (code) => resolve({ code, stdout, stderr }));
    });

  const switched = (async () => {
    const ctx = await setup();
    try {
      const added = await zclaude(
        ["account", "add", "work", "--provider", "anthropic", "--share", "all", "--no-login", "--yes"],
        ctx,
      );
      assert.equal(added.code, 0, added.stderr);
      assert.equal((await zclaude(["use", "work"], ctx)).code, 0);
      const wrapper = spawn(process.execPath, [BIN, "exec", "--wrapper", "--", ctx.claude, ...STREAM], {
        env: ctx.env,
        cwd: ctx.cwd,
      });
      let stdout = "";
      wrapper.stdout.on("data", (chunk) => (stdout += chunk));
      const exited = closed(wrapper);
      wrapper.stdin.write('{"type":"user","message":"one"}\n');
      await sleep(300);
      // Switch while the turn is running (it ends 1.5 s after the message).
      assert.equal((await zclaude(["use", "claude"], ctx)).code, 0);
      const code = await Promise.race([exited, sleep(20_000).then(() => "timeout")]);
      if (code === "timeout") wrapper.kill("SIGKILL");
      assert.equal(code, 0, "claude ended by itself at the boundary");
      const said = await readFile(ctx.out, "utf8");
      assert.match(said, /got user[\s\S]*result[\s\S]*stdin EOF/u, said);
      assert.equal(
        stdout,
        '{"type":"system","subtype":"init"}\n{"type":"assistant","message":"hi"}\n{"type":"result","subtype":"success"}\n',
      );
    } finally {
      await ctx.home.cleanup();
    }
  })();

  const terminal = (async () => {
    const ctx = await setup();
    try {
      await zclaude(
        ["account", "add", "work", "--provider", "anthropic", "--share", "all", "--no-login", "--yes"],
        ctx,
      );
      await zclaude(["use", "work"], ctx);
      const wrapper = spawn(process.execPath, [BIN, "exec", "--wrapper", "--", ctx.claude, "--verbose"], {
        env: ctx.env,
        cwd: ctx.cwd,
      });
      wrapper.stdin.write('{"type":"user","message":"x"}\n');
      await sleep(500);
      await zclaude(["use", "claude"], ctx);
      // Not stream-json, so the hand-over never ends it; it ends when stdin does.
      await sleep(7000);
      assert.equal(wrapper.exitCode, null, "still running: nothing ended it");
      wrapper.stdin.end();
      await closed(wrapper);
      const said = await readFile(ctx.out, "utf8");
      assert.match(said, /stdin EOF/u);
    } finally {
      await ctx.home.cleanup();
    }
  })();

  const inheritedRun = (async () => {
    const ctx = await setup();
    try {
      const inherited = join(ctx.home.dir, "elsewhere");
      await mkdir(inherited, { recursive: true });
      const env = { ...ctx.env, CLAUDE_CONFIG_DIR: inherited };
      const wrapper = spawn(process.execPath, [BIN, "exec", "--wrapper", "--", ctx.claude, ...STREAM], {
        env,
        cwd: ctx.cwd,
      });
      let stdout = "";
      wrapper.stdout.on("data", (chunk) => (stdout += chunk));
      wrapper.stdin.write('{"type":"user","message":"one"}\n');
      await sleep(2500);
      await zclaude(["use", "claude"], { ...ctx, env });
      await sleep(6500);
      assert.equal(wrapper.exitCode, null, "an inherited account is never moved");
      assert.match(stdout, /"type":"result"/u);
      wrapper.stdin.end();
      await closed(wrapper);
    } finally {
      await ctx.home.cleanup();
    }
  })();

  // The three share nothing, so they run side by side; the relay polls every
  // 2 s and waits 3 s of quiet, which no test can shorten from outside.
  it("lets a running turn finish and be relayed, then ends claude at the boundary after a switch", () => switched);
  it("does not relay a session that is not stream-json (a terminal's): claude keeps the editor's pipes", () =>
    terminal);
  it("never relays a session on an inherited CLAUDE_CONFIG_DIR", () => inheritedRun);
});
