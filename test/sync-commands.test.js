/* eslint-disable unicorn/max-nested-calls, unicorn/no-global-object-property-assignment, unicorn/no-return-array-push, unicorn/no-top-level-assignment-in-function, unicorn/no-unnecessary-global-this -- test idioms: hooks assign per-test state, fakes record calls in one line, and a timer or a global is patched by assignment */
// `zclaude sync`: what each command reads, what it writes, and what `sync off`
// leaves behind. Drive is in memory, Google never reached; the home is a
// temporary one with the file secret store.

import assert from "node:assert/strict";
import { syncBuiltinESMExports } from "node:module";
import fsPromises, { stat, writeFile } from "node:fs/promises";
import { afterEach, beforeEach, describe, it } from "node:test";

import { PassThrough, Writable } from "node:stream";

import { cmdSyncGroup, editorChannel } from "../src/sync-commands.js";
import { EXIT } from "../src/errors.js";
import { createDeviceKey, createKeyring, encodeKey } from "../src/sync/crypto.js";
import { grantName, requestJoin, requestName } from "../src/sync/devices.js";
import { ownJournalPath, readSyncState, updateSyncState } from "../src/sync/engine.js";
import { syncDir, syncStatePath } from "../src/sync/paths.js";
import { readSecret, writeSecret } from "../src/sync/secrets.js";
import { KEYRING_NAME } from "../src/sync/vault.js";
import { captureOutput, isolatedEnv, tempHome } from "./helpers.js";
import { fakeDrive } from "./sync-fixtures.js";

const LINUX = "linux";
const T0 = 1_800_000_000_000;
const EMPTY_ROUND = { applied: [], pushed: [], machines: ["here"], conflicts: [], pending: [] };

let home;
let env;
let drive;
let revoked;
let service;

/** What a machine with sync on leaves in its home: every file `sync off` has to take away. */
async function syncedMachine() {
  await writeSecret("google", JSON.stringify({ refreshToken: "r", email: "me@example.com" }), { env, platform: LINUX });
  await writeSecret("vault", encodeKey(Buffer.alloc(32, 7)), { env, platform: LINUX });
  await writeSecret("device", JSON.stringify(createDeviceKey()), { env, platform: LINUX });
  await writeFile(ownJournalPath(env), "{}");
  await updateSyncState(
    () => ({
      machine: "m-here",
      email: "me@example.com",
      session: "s1",
      fsm: { state: "idle", failures: 0, retryAt: null, rejected: 3 },
      pageToken: "42",
      clock: [T0, 1, "m-here"],
      applied: { "profile/work": { h: [T0, 0, "m-here"], hash: "x" } },
      lastSync: "2026-12-19T10:00:00.000Z",
      lastError: "an old failure",
      fingerprint: "1,2,3",
      pending: [{ machine: "m-other", label: "other", code: "123456", at: T0 }],
    }),
    env,
  );
  await drive.create(KEYRING_NAME, "{}");
  await drive.create("journal-m-here.json", "{}");
  await drive.create("journal-m-other.json", "{}");
  await drive.create("device-m-here.json", "{}");
  await drive.create("device-m-other.json", "{}");
  await drive.create(requestName("m-here"), "{}");
}

const deps = (extra = {}) => ({
  interactive: false,
  service,
  connect: async () => ({ drive, auth: { revoke: async () => (revoked += 1) } }),
  round: async () => EMPTY_ROUND,
  ...extra,
});
const sync = (args, options = {}, extra = {}) =>
  captureOutput(() => cmdSyncGroup({ env, options: { args, ...options } }, deps(extra)));
const names = () => [...drive.files.values()].map((file) => file.name).toSorted((a, b) => a.localeCompare(b, "en"));
const exists = (path) =>
  stat(path)
    .then(() => true)
    .catch(() => false);

beforeEach(async () => {
  home = await tempHome();
  env = isolatedEnv(home.dir);
  await fsPromises.mkdir(syncDir(env), { recursive: true });
  drive = fakeDrive();
  revoked = 0;
  const uninstalled = [];
  service = { uninstalled, install: async () => ({ installed: true }), uninstall: async () => uninstalled.push(1) };
});
afterEach(async () => home.cleanup());

describe("sync off", () => {
  it("removes this machine's local journal, device key, sign-in, vault key, clock, pending and email, and gives it a new id", async () => {
    await syncedMachine();
    await sync(["off"]);
    assert.equal(await exists(ownJournalPath(env)), false, "no local journal to upload again");
    for (const which of ["google", "vault", "device"]) {
      assert.equal(await readSecret(which, { env, platform: LINUX }), null, which);
    }
    const state = await readSyncState(env);
    assert.notEqual(state.machine, "m-here", "a new machine id: nothing keyed to the old one is ever read again");
    assert.deepEqual(
      {
        email: state.email,
        session: state.session,
        pageToken: state.pageToken,
        clock: state.clock,
        applied: state.applied,
        lastSync: state.lastSync,
        lastError: state.lastError,
        fingerprint: state.fingerprint,
        pending: state.pending,
        fsm: state.fsm,
      },
      {
        email: null,
        session: null,
        pageToken: null,
        clock: null,
        applied: {},
        lastSync: null,
        lastError: null,
        fingerprint: null,
        pending: [],
        fsm: { state: "off", failures: 0, retryAt: null, rejected: 0 },
      },
    );
    assert.equal(revoked, 1, "the sign-in is revoked at Google");
    assert.equal(service.uninstalled.length, 1);
  });

  it("in Drive removes this machine's device record and request and nothing of another machine's, keeping its journal", async () => {
    await syncedMachine();
    await sync(["off"]);
    assert.deepEqual(
      names(),
      [KEYRING_NAME, "device-m-other.json", "journal-m-here.json", "journal-m-other.json"].toSorted((a, b) =>
        a.localeCompare(b, "en"),
      ),
    );
  });

  it("--forget also removes this machine's journal from Drive, and nothing local re-uploads it", async () => {
    await syncedMachine();
    await sync(["off"], { forget: true });
    assert.deepEqual(
      names(),
      [KEYRING_NAME, "device-m-other.json", "journal-m-other.json"].toSorted((a, b) => a.localeCompare(b, "en")),
    );
    assert.equal(await exists(ownJournalPath(env)), false, "the file the next round would have pushed is gone");
    assert.equal((await readSyncState(env)).applied !== undefined, true);
    assert.deepEqual((await readSyncState(env)).applied, {}, "and the next `sync on` is a join, not a continuation");
  });

  it("--erase deletes the whole vault from Drive after asking, and --yes skips the asking", async () => {
    await syncedMachine();
    await assert.rejects(sync(["off"], { erase: true }), /needs --yes/u, "without a terminal it needs --yes");
    assert.equal(names().length, 6, "and nothing was deleted");
    assert.equal(await exists(ownJournalPath(env)), true, "nor locally");
    await sync(["off"], { erase: true, yes: true });
    assert.deepEqual(names(), []);
    assert.equal(await exists(ownJournalPath(env)), false);
    assert.equal(revoked, 1);
  });

  it("while signed out of Google it still clears everything local, and says what Drive keeps", async () => {
    await syncedMachine();
    const out = await sync(["off"], { forget: true }, { connect: async () => null });
    assert.match(out.err, /not signed in/u);
    assert.equal(await exists(ownJournalPath(env)), false);
    assert.equal((await readSyncState(env)).fsm.state, "off");
    assert.equal(names().length, 6, "Drive was out of reach");
  });

  it("is safe to run twice, and on a machine that never synced", async () => {
    await sync(["off"]);
    await sync(["off"]);
    assert.equal((await readSyncState(env)).fsm.state, "off");
  });
});

describe("sync status", () => {
  it("reads state.json and nothing else: no secret, no Drive, no network", async () => {
    await syncedMachine();
    const reads = [];
    const original = fsPromises.readFile;
    const fetched = [];
    const realFetch = globalThis.fetch;
    fsPromises.readFile = (path, ...rest) => {
      reads.push(String(path));
      return original(path, ...rest);
    };
    syncBuiltinESMExports();
    globalThis.fetch = async (url) => {
      fetched.push(String(url));
      throw new Error("no network");
    };
    try {
      const out = await sync(
        ["status"],
        { json: true },
        { connect: async () => assert.fail("status asked for Drive") },
      );
      const summary = JSON.parse(out.out);
      assert.equal(summary.enabled, true);
      assert.equal(summary.state, "idle");
      assert.equal(summary.email, "me@example.com");
      assert.equal(summary.machine.id, "m-here");
      assert.equal(Object.hasOwn(summary, "tokens"), false, "no synced tokens to report");
      assert.equal(summary.pending[0].code, "123456");
    } finally {
      fsPromises.readFile = original;
      syncBuiltinESMExports();
      globalThis.fetch = realFetch;
    }
    assert.deepEqual(fetched, []);
    assert.deepEqual(
      reads.filter((path) => !path.endsWith("state.json")),
      [],
      "the only file read is the sync record",
    );
    assert.ok(reads.includes(syncStatePath(env)));
  });

  it("says off, signed out with the reason, or on, and the editor's `enabled` is true only while rounds run", async () => {
    const say = async () => JSON.parse((await sync(["status"], { json: true })).out);
    assert.deepEqual([(await say()).enabled, (await say()).state], [false, "off"]);
    await updateSyncState(
      () => ({ fsm: { state: "signed_out", failures: 0, retryAt: null, rejected: 0 }, lastError: "revoked" }),
      env,
    );
    const signedOut = await say();
    assert.equal(signedOut.enabled, false, "the editor shows sign in, not on");
    assert.equal(signedOut.state, "signed_out");
    const text = (await sync(["status"])).out;
    assert.match(text, /^Sync signed out$/mu);
    assert.match(text, /revoked/u, "with the reason");
    assert.match(text, /Sign in again: `zclaude sync on`/u);
    for (const state of ["idle", "syncing", "waiting"]) {
      await updateSyncState(() => ({ fsm: { state, failures: 0, retryAt: null, rejected: 0 } }), env);
      assert.equal((await say()).enabled, true, state);
    }
  });
});

describe("sync now", () => {
  it("is refused while sync is off, and says why while signed out", async () => {
    await assert.rejects(sync(["now"]), /Sync is off/u);
    await updateSyncState(() => ({ fsm: { state: "idle", failures: 0, retryAt: null, rejected: 0 } }), env);
    await assert.rejects(sync(["now"], {}, { connect: async () => null }), /no longer accepts/u);
    assert.equal((await readSyncState(env)).fsm.state, "signed_out");
  });

  it("puts the watch service back, even when the round fails: sync is on and nothing else would", async () => {
    await updateSyncState(() => ({ fsm: { state: "idle", failures: 0, retryAt: null, rejected: 0 } }), env);
    let installs = 0;
    const install = async () => {
      installs += 1;
      return { installed: true };
    };
    await sync(["now"], {}, { service: { install } });
    assert.equal(installs, 1);
    const failing = async () => {
      throw new Error("the Keychain refused a write");
    };
    await assert.rejects(sync(["now"], {}, { service: { install }, round: failing }), /Keychain refused/u);
    assert.equal(installs, 2);
    const refused = await sync(
      ["now"],
      {},
      { service: { install: async () => ({ installed: false, detail: "no gui" }) } },
    );
    assert.match(refused.err, /background sync service is not running \(no gui\)/u);
  });
});

describe("sync on", () => {
  const signedIn = { refreshToken: "refresh", email: "me@example.com" };
  const on = (extra = {}) =>
    sync(["on"], {}, { interactive: true, signIn: async () => signedIn, driveOf: () => drive, ...extra });

  it("on a machine that already holds the vault's key does not join: no request is written and no passphrase is asked", async () => {
    const made = await createKeyring("a long recovery passphrase");
    await drive.create(KEYRING_NAME, JSON.stringify(made.keyring));
    await writeSecret("vault", encodeKey(made.vaultKey), { env, platform: LINUX });
    const before = [...drive.calls];
    await on();
    assert.deepEqual(
      drive.calls.slice(before.length).filter((call) => call.includes("request")),
      [],
      "nothing was asked of another machine",
    );
    assert.ok(!names().includes(requestName((await readSyncState(env)).machine)));
    const state = await readSyncState(env);
    assert.equal(state.fsm.state, "idle");
    assert.equal(state.email, "me@example.com");
    assert.ok(state.session, "a new session, so a running watch starts again");
    assert.ok(
      names().some((name) => name.startsWith("device-")),
      "the machine is recorded in the vault",
    );
    assert.equal(service.uninstalled.length, 0);
  });

  it("installs the watch service even when the first round fails, so the watch retries it", async () => {
    // 0.5.6 on a machine joined over SSH: the round threw writing a Z.ai key, before the service went in.
    const made = await createKeyring("a long recovery passphrase");
    await drive.create(KEYRING_NAME, JSON.stringify(made.keyring));
    await writeSecret("vault", encodeKey(made.vaultKey), { env, platform: LINUX });
    let installs = 0;
    const install = async () => {
      installs += 1;
      return { installed: true };
    };
    const failing = async () => {
      throw new Error("the Keychain refused a write");
    };
    await assert.rejects(on({ service: { install }, round: failing }), /Keychain refused/u);
    assert.equal(installs, 1);
  });

  it("starts the watch service once and records a session each time it runs", async () => {
    const made = await createKeyring("a long recovery passphrase");
    await drive.create(KEYRING_NAME, JSON.stringify(made.keyring));
    await writeSecret("vault", encodeKey(made.vaultKey), { env, platform: LINUX });
    let installs = 0;
    const install = async () => {
      installs += 1;
      return { installed: true };
    };
    await on({ service: { install } });
    const first = (await readSyncState(env)).session;
    await on({ service: { install } });
    assert.equal(installs, 2);
    assert.notEqual((await readSyncState(env)).session, first);
  });

  // The editor's `api sync-on`: no terminal, each step out as a JSON line, the passphrase in on stdin.
  describe("from the editor", () => {
    /** An editor channel over in-memory streams: lines the "editor" types, and the events it was told. */
    function editorSide() {
      const input = new PassThrough();
      const told = [];
      const output = new Writable({
        write(chunk, _encoding, done) {
          for (const line of String(chunk).split("\n")) if (line) told.push(JSON.parse(line));
          done();
        },
      });
      return { channel: editorChannel(input, output), type: (line) => input.write(`${line}\n`), told };
    }

    it("on the first machine says each step, takes the passphrase from the editor, and says done only after the vault exists", async () => {
      const editor = editorSide();
      let asked = null;
      const obtainKey = async (_drive, { askNewPassphrase }) => {
        asked = await askNewPassphrase();
        return { vaultKey: Buffer.alloc(32, 7), how: "created", existed: false };
      };
      const signInWithUrl = async ({ onUrl, returnTo }) => {
        onUrl("https://accounts.example/consent");
        assert.equal(returnTo, "VS Code", "the browser page sends the person back to the editor");
        return signedIn;
      };
      const pending = sync(
        ["on"],
        { editor: true },
        {
          interactive: false,
          signIn: signInWithUrl,
          driveOf: () => drive,
          obtainKey,
          editor: editor.channel,
        },
      );
      // The editor answers the passphrase step when it is asked; a short one is refused first.
      const answer = async () => {
        const tick = () =>
          new Promise((resolve) => {
            setImmediate(resolve);
          });
        for (let tries = 0; tries < 200 && editor.told.every((one) => one.event !== "passphrase"); tries += 1)
          await tick();
        editor.type("short");
        editor.type("a long recovery passphrase");
      };
      await Promise.all([pending, answer()]);
      assert.equal(asked, "a long recovery passphrase");
      const steps = editor.told.map((one) => one.event);
      assert.deepEqual(steps, ["open", "signed-in", "passphrase", "passphrase", "done"]);
      assert.equal(editor.told[3].error, "at least 12 characters");
      const { machine, label, ...rest } = editor.told.at(-1);
      assert.deepEqual(rest, { event: "done", how: "created", email: "me@example.com", service: true });
      assert.ok(machine && label, "it says which machine joined, for `sync add` on the other end");
    });

    it("joining says the code; a recovery passphrase typed in the editor opens the vault, a wrong one is said and asked again", async () => {
      const editor = editorSide();
      const made = await createKeyring("a long recovery passphrase");
      let opened = null;
      const obtainKey = async (_drive, { onJoin, askRecoveryPassphrase }) => {
        await onJoin({ code: "123456", askPassphrase: true });
        const typed = askRecoveryPassphrase(made.keyring, new AbortController().signal);
        editor.type("not the passphrase at all");
        editor.type("a long recovery passphrase");
        opened = await typed;
        return { vaultKey: opened, how: "recovered", existed: true };
      };
      await sync(
        ["on"],
        { editor: true },
        {
          interactive: false,
          signIn: async () => signedIn,
          driveOf: () => drive,
          obtainKey,
          editor: editor.channel,
        },
      );
      assert.deepEqual(opened, made.vaultKey);
      const join = editor.told.find((one) => one.event === "join");
      assert.deepEqual([join.code, join.passphrase], ["123456", true]);
      const wrong = editor.told.find((one) => one.event === "passphrase" && one.kind === "recovery");
      assert.ok(wrong?.error, "the wrong passphrase is said");
      assert.equal(wrong.left, 2);
      assert.equal(editor.told.at(-1).event, "done");
    });

    it("waiting for the approval, an abort ends the passphrase wait without a passphrase", async () => {
      const editor = editorSide();
      const made = await createKeyring("a long recovery passphrase");
      let result = "unset";
      const obtainKey = async (_drive, { askRecoveryPassphrase }) => {
        const stop = new AbortController();
        const typed = askRecoveryPassphrase(made.keyring, stop.signal);
        stop.abort();
        result = await typed;
        return { vaultKey: made.vaultKey, how: "approved", existed: true };
      };
      await sync(
        ["on"],
        { editor: true },
        {
          interactive: false,
          signIn: async () => signedIn,
          driveOf: () => drive,
          obtainKey,
          editor: editor.channel,
        },
      );
      assert.equal(result, null, "the approval won; no passphrase was needed");
    });

    it("a closed channel cancels the first machine's passphrase instead of hanging", async () => {
      const input = new PassThrough();
      const channel = editorChannel(input, new Writable({ write: (_c, _e, done) => done() }));
      input.end();
      assert.equal(await channel.next(), null);
    });
  });

  it("is refused without a terminal, before anything is signed in", async () => {
    await assert.rejects(sync(["on"], {}, { interactive: false }), /needs a terminal/u);
  });

  it("says nobody approved when the request ran out, and a refusal when it was withdrawn", async () => {
    await assert.rejects(
      on({ obtainKey: async () => ({ vaultKey: null, why: "expired", existed: true }) }),
      /15 minutes/u,
    );
    await assert.rejects(
      on({ obtainKey: async () => ({ vaultKey: null, why: "refused", existed: true }) }),
      /refused or withdrawn/u,
    );
  });
});

describe("sync approve and deny", () => {
  async function inVault() {
    await writeSecret("google", JSON.stringify({ refreshToken: "r", email: "me@example.com" }), {
      env,
      platform: LINUX,
    });
    await writeSecret("vault", encodeKey(Buffer.alloc(32, 9)), { env, platform: LINUX });
    const device = createDeviceKey();
    const asked = await requestJoin(drive, {
      machine: "m-new",
      label: "new laptop",
      publicKey: device.publicKey,
      now: Date.now(),
    });
    return asked;
  }

  it("approves with --yes, writing one grant and taking the request away; a second approve says it was already done", async () => {
    await inVault();
    const out = await sync(["approve", "m-new"], { yes: true });
    assert.match(out.err + out.out, /approved/u);
    assert.ok(names().includes(grantName("m-new")));
    assert.ok(!names().includes(requestName("m-new")));
    const again = await sync(["approve", "m-new"], { yes: true });
    assert.match(again.err + again.out, /No request/u);
  });

  it("deny takes the request away so the other machine stops waiting", async () => {
    await inVault();
    await sync(["deny", "m-new"]);
    assert.ok(!names().includes(requestName("m-new")));
  });

  it("cannot approve from a machine that is not syncing", async () => {
    await assert.rejects(sync(["approve"]), /not syncing/u);
  });

  it("with several waiting and none named, it names them and approves none", async () => {
    await inVault();
    await requestJoin(drive, {
      machine: "m-two",
      label: "two",
      publicKey: createDeviceKey().publicKey,
      now: Date.now(),
    });
    const result = await captureOutput(() => cmdSyncGroup({ env, options: { args: ["approve"], yes: true } }, deps()));
    assert.equal(result.value, EXIT.USAGE);
    assert.ok(!names().includes(grantName("m-new")));
  });
});

describe("an unknown subcommand", () => {
  it("is a usage error naming the ones there are", async () => {
    await assert.rejects(sync(["bogus"]), /is not a command/u);
    assert.equal(await exists(syncStatePath(env)), false, "and wrote nothing");
  });
});
