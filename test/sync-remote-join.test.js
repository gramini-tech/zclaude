// `zclaude sync add <host>`: joining a machine reached over SSH from the machine
// with the browser (sync/remote-join.js and sync-commands.js cmdAdd). `ssh` is
// faked by a child that speaks the other machine's JSON steps; the vault is the
// sync tests' in-memory Drive.

import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import { afterEach, beforeEach, describe, it } from "node:test";

import { cmdSyncGroup } from "../src/sync-commands.js";
import { createDeviceKey, createKeyring, encodeKey } from "../src/sync/crypto.js";
import { grantName, requestJoin, requestName } from "../src/sync/devices.js";
import { updateSyncState } from "../src/sync/engine.js";
import { writeSecret } from "../src/sync/secrets.js";
import { putRegistered } from "../src/profiles/registry.js";
import { freePort, sshJoin } from "../src/sync/remote-join.js";
import { captureOutput, isolatedEnv, tempHome } from "./helpers.js";
import { fakeDrive } from "./sync-fixtures.js";

/** An `ssh` that answers with `events`, one JSON line each, then exits with `code`. */
function fakeSsh(events, { code = 0 } = {}) {
  const calls = [];
  const spawnImpl = (command, args) => {
    calls.push([command, ...args]);
    const child = new EventEmitter();
    child.stdout = new PassThrough();
    child.stdin = new PassThrough();
    child.killed = false;
    child.kill = () => {
      child.killed = true;
      child.stdout.end();
      setImmediate(() => child.emit("close", 143));
    };
    setImmediate(async () => {
      for (const event of events) {
        if (child.killed) return;
        child.stdout.write(`${JSON.stringify(event)}\n`);
        await new Promise((resolve) => {
          setImmediate(resolve);
        });
      }
      if (child.killed) return;
      child.stdout.end();
      setImmediate(() => child.emit("close", code));
    });
    return child;
  };
  return { calls, spawnImpl };
}

const STEPS = [
  { event: "open", url: "https://accounts.google.com/o/oauth2/v2/auth?x" },
  { event: "signed-in", email: "me@example.com" },
  { event: "join", code: "123456", machine: "m-mini", label: "mini", passphrase: true },
  { event: "done", how: "approved", email: "me@example.com", machine: "m-mini", label: "mini" },
];

describe("joining over SSH", () => {
  it("runs `sync on` there through a tunnel for its callback, opens the page here and answers each step", async () => {
    const ssh = fakeSsh(STEPS);
    const opened = [];
    const joins = [];
    const port = await freePort();
    const joined = await sshJoin({
      host: "mini",
      port,
      openUrl: (url) => {
        opened.push(url);
      },
      onJoin: async (event) => {
        joins.push(event);
      },
      spawnImpl: ssh.spawnImpl,
    });
    const [command, ...args] = ssh.calls[0];
    assert.equal(command, "ssh");
    assert.deepEqual(args.slice(0, 4), ["-o", "ExitOnForwardFailure=yes", "-L", `${port}:127.0.0.1:${port}`]);
    assert.equal(args[4], "mini");
    assert.match(args[5], new RegExp(`sync on --editor --callback-port ${port}$`, "u"));
    assert.deepEqual(opened, ["https://accounts.google.com/o/oauth2/v2/auth?x"]);
    assert.deepEqual(joins[0], STEPS[2]);
    assert.deepEqual(joined, { machine: "m-mini", label: "mini", how: "approved", email: "me@example.com" });
  });

  it("says how to install zclaude there when the command is not found", async () => {
    await assert.rejects(
      sshJoin({
        host: "mini",
        port: 1,
        openUrl() {},
        onJoin: async () => {},
        spawnImpl: fakeSsh([], { code: 127 }).spawnImpl,
      }),
      /zclaude is not installed on mini: run `ssh mini 'curl/u,
    );
  });

  it("stops the other machine when a step here refuses, and fails with that reason", async () => {
    await assert.rejects(
      sshJoin({
        host: "mini",
        port: 1,
        openUrl() {},
        onSignedIn: () => {
          throw new Error("another Google account");
        },
        onJoin: async () => assert.fail("never reached"),
        spawnImpl: fakeSsh(STEPS).spawnImpl,
      }),
      /another Google account/u,
    );
  });
});

describe("zclaude sync add", () => {
  let home;
  let env;
  let drive;
  const mini = createDeviceKey();
  beforeEach(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir);
    drive = fakeDrive();
    const made = await createKeyring("a long recovery passphrase");
    await writeSecret("vault", encodeKey(made.vaultKey), { env });
    await updateSyncState(
      () => ({
        machine: "m-here",
        email: "me@example.com",
        fsm: { state: "idle", failures: 0, retryAt: null, rejected: 0 },
      }),
      env,
    );
    await putRegistered(
      {
        name: "work",
        provider: "anthropic",
        dir: join(home.dir, "work"),
        account: { accountUuid: "a", organizationUuid: "o" },
      },
      env,
    );
  });
  afterEach(() => home.cleanup());

  /** The other machine's side: it publishes its request and device, then reports the code it shows. */
  const joinAs =
    (code) =>
    async ({ onJoin, onSignedIn }) => {
      onSignedIn("me@example.com");
      const request = await requestJoin(drive, { machine: "m-mini", label: "mini", publicKey: mini.publicKey });
      await drive.create(
        "device-m-mini.json",
        JSON.stringify({ v: 1, machine: "m-mini", label: "mini", publicKey: mini.publicKey, at: 5 }),
      );
      await onJoin({ code: code ?? request.code, machine: "m-mini", label: "mini" });
      return { machine: "m-mini", label: "mini", how: "approved", email: "me@example.com" };
    };
  /** The batch sign-in, answering for every account as its own, without a browser. */
  const mint = async ({ accounts, onPage, onSettled }) => {
    onPage("http://localhost:1/k/", new Map(), []);
    const results = new Map();
    for (const one of accounts) {
      const minted = {
        blob: { claudeAiOauth: { accessToken: "t", refreshToken: "r", expiresAt: 9e15 } },
        owner: { accountUuid: "a", organizationUuid: "o", email: null, organization: null },
      };
      one.check(minted.owner);
      await onSettled(one.name, minted);
      results.set(one.name, minted);
    }
    return results;
  };
  const pickUp = async () => {
    for (const file of drive.files.values()) if (file.name.startsWith("login-m-mini-")) await drive.remove(file.id);
  };
  const add = (sshJoinImpl, options = {}) =>
    captureOutput(() =>
      cmdSyncGroup(
        { env, options: { args: ["add", "mini"], ...options } },
        {
          interactive: true,
          connect: async () => ({ drive }),
          sshJoin: sshJoinImpl,
          mint,
          sleep: pickUp,
          waitMs: 10_000,
        },
      ),
    );

  it("approves the machine when the vault's request shows its code, then signs its accounts in", async () => {
    const { out, err, value } = await add(joinAs());
    assert.equal(value, 0);
    assert.ok(
      drive.files.values().some((file) => file.name === grantName("m-mini")),
      "the grant was written",
    );
    assert.match(err, /Approved mini \(code \d{3} \d{3}\)/u);
    assert.match(err, /mini is syncing \(approved\)/u);
    assert.match(out, /^1 of 1 accounts signed in on mini$/mu);
  });

  it("refuses a request whose code is not the one the machine reported, and approves nothing", async () => {
    await assert.rejects(add(joinAs("000000")), /does not show mini's code; it was refused/u);
    assert.equal(
      drive.files.values().some((file) => file.name === grantName("m-mini")),
      false,
    );
    assert.equal(
      drive.files.values().some((file) => file.name === requestName("m-mini")),
      false,
      "the request is gone",
    );
  });

  it("with --no-login joins and stops there", async () => {
    const { out } = await add(joinAs(), { noLogin: true });
    assert.doesNotMatch(out, /accounts signed in/u);
  });

  it("needs this machine to be syncing first", async () => {
    await assert.rejects(
      captureOutput(() =>
        cmdSyncGroup({ env, options: { args: ["add", "mini"] } }, { interactive: true, connect: async () => null }),
      ),
      /not syncing/u,
    );
  });
});
