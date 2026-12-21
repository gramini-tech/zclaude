/* eslint-disable no-promise-executor-return, prefer-destructuring, unicorn/no-return-array-push, unicorn/prefer-iterator-helpers -- test idioms: hooks assign per-test state, fakes record calls in one line, and a timer or a global is patched by assignment */
// How a machine comes to hold the vault key: creating the vault only once,
// joining by approval, grants that are used once and expire with their
// request, and what a withdrawn request leaves behind.

import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { describe, it } from "node:test";

import {
  createDeviceKey,
  createKeyring,
  deviceCode,
  encodeKey,
  keyringOpens,
  unlockKeyring,
} from "../src/sync/crypto.js";
import {
  GRANT_POLL_MAX_MS,
  GRANT_POLL_MS,
  REQUEST_TTL_MS,
  approve,
  deny,
  deviceName,
  grantName,
  leaveVault,
  pendingRequests,
  publishDevice,
  requestJoin,
  requestName,
  waitForGrant,
} from "../src/sync/devices.js";
import { KEYRING_NAME, createVault, obtainVaultKey, oldestFirst, showCode } from "../src/sync/vault.js";
import { fakeDrive } from "./sync-fixtures.js";

const T0 = 1_800_000_000_000;
const PASSPHRASE = "a long recovery passphrase";
const names = (drive) =>
  [...drive.files.values()].map((file) => file.name).toSorted((a, b) => a.localeCompare(b, "en"));
/** A sleep that gives the event loop a turn, so a prompt or a scrypt can finish while the wait spins. */
const noSleep = () => new Promise((resolve) => setImmediate(resolve));

/** A machine: its id, label and device key. */
function machine(id) {
  const device = createDeviceKey();
  return { me: { machine: id, label: `${id} laptop`, publicKey: device.publicKey }, device };
}

describe("a join code on screen", () => {
  // The code both screens compare. It once printed the code of the code it was given.
  it("is the code it is given, split in two", () => {
    assert.equal(showCode("211532"), "211 532");
    const key = createDeviceKey().publicKey;
    const code = deviceCode(key);
    assert.equal(showCode(code).replace(" ", ""), code);
  });
});

describe("creating the vault", () => {
  it("makes the keyring and keeps its key when no other keyring is there", async () => {
    const drive = fakeDrive();
    const made = await createVault(drive, PASSPHRASE);
    assert.equal(made.won, true);
    assert.deepEqual(names(drive), [KEYRING_NAME]);
    const keyring = JSON.parse([...drive.files.values()][0].text);
    assert.equal(keyringOpens(keyring, made.vaultKey), true, "the check value opens under the vault key");
    assert.equal(keyringOpens(keyring, randomBytes(32)), false, "and under no other");
    assert.deepEqual(await unlockKeyring(keyring, PASSPHRASE), made.vaultKey);
  });

  /** Two machines uploading at the same moment: each list happens after both creates. */
  async function race(firstLists) {
    const drive = fakeDrive();
    const a = createVault(drive, PASSPHRASE);
    const b = createVault(drive, PASSPHRASE);
    const [one, two] = firstLists ? [a, b] : [b, a];
    return { drive, results: await Promise.all([one, two]) };
  }

  it("two first machines at once: exactly one keeps its key, and one keyring is left", async () => {
    for (const order of [true, false]) {
      const { drive, results } = await race(order);
      assert.equal(results.filter((one) => one.won).length, 1, "one winner");
      assert.deepEqual(names(drive), [KEYRING_NAME], "one keyring in the folder");
      const winner = results.find((one) => one.won);
      const keyring = JSON.parse([...drive.files.values()][0].text);
      assert.equal(keyringOpens(keyring, winner.vaultKey), true, "the keyring left is the winner's");
      assert.equal(keyringOpens(keyring, results.find((one) => !one.won).vaultKey), false);
    }
  });

  it("the keyring created first wins, by created time, and by id when the times are equal", () => {
    const early = { id: "z", createdTime: "2026-12-19T10:00:00.000Z" };
    const late = { id: "a", createdTime: "2026-12-19T10:00:00.001Z" };
    assert.deepEqual([late, early].toSorted(oldestFirst), [early, late]);
    const tieA = { id: "a", createdTime: "2026-12-19T10:00:00.000Z" };
    const tieB = { id: "b", createdTime: "2026-12-19T10:00:00.000Z" };
    assert.deepEqual([tieB, tieA].toSorted(oldestFirst), [tieA, tieB]);
  });

  it("the loser takes the winner's key by approval, is never asked for a passphrase, and leaves one keyring", async () => {
    const drive = fakeDrive();
    const theirs = await createKeyring(PASSPHRASE);
    const create = drive.create;
    // The other machine's keyring lands, older than ours, between our look at the folder and our upload.
    drive.create = async (name, text) => {
      if (name === KEYRING_NAME) {
        drive.files.set("theirs", {
          id: "theirs",
          name: KEYRING_NAME,
          text: JSON.stringify(theirs.keyring),
          createdTime: "2026-12-19T09:00:00.000Z",
        });
      }
      return create(name, text);
    };
    const { me, device } = machine("loser");
    const approver = approveWhenAsked(drive, theirs.vaultKey, "loser");
    let asked = 0;
    const done = await obtainVaultKey(drive, {
      me,
      device,
      askNewPassphrase: async () => PASSPHRASE,
      askRecoveryPassphrase: async () => {
        asked += 1;
        return null;
      },
      now: () => T0,
      sleep: approver.sleep,
    });
    assert.equal(done.how, "approved");
    assert.deepEqual(done.vaultKey, theirs.vaultKey, "the winner's key, not the one it made");
    assert.equal(done.existed, false);
    assert.equal(asked, 0, "the passphrase it typed wrapped a keyring that is gone");
    assert.deepEqual([...drive.files.keys()], ["theirs"], "its own keyring was removed, and nothing else is left");
  });
});

/**
 * A `sleep` that approves the request of `joiner` the first time it is called:
 * what a person at another machine does while the joiner waits.
 */
function approveWhenAsked(drive, vaultKey, joiner) {
  let approved = false;
  return {
    sleep: async () => {
      if (approved) return;
      const [request] = await pendingRequests(drive, { self: null, now: T0 }).catch(() => []);
      if (!request || request.machine !== joiner) return;
      approved = true;
      await approve(drive, request, vaultKey, { now: T0 });
    },
  };
}

describe("obtaining the vault key", () => {
  it("keeps the key this machine holds when it opens the vault: nothing is asked, nothing is written", async () => {
    const drive = fakeDrive();
    const made = await createVault(drive, PASSPHRASE);
    const before = [...drive.calls];
    const { me, device } = machine("m1");
    const got = await obtainVaultKey(drive, {
      stored: encodeKey(made.vaultKey),
      me,
      device,
      askNewPassphrase: async () => assert.fail("no new passphrase"),
      askRecoveryPassphrase: async () => assert.fail("no recovery passphrase"),
    });
    assert.deepEqual(got, { vaultKey: made.vaultKey, how: "kept", existed: true });
    assert.deepEqual(drive.calls, before, "no request, no device record");
  });

  it("does not keep a key that opens nothing: the vault was made again, so it joins", async () => {
    const drive = fakeDrive();
    const made = await createVault(drive, PASSPHRASE);
    const { me, device } = machine("m1");
    const approver = approveWhenAsked(drive, made.vaultKey, "m1");
    const got = await obtainVaultKey(drive, {
      stored: encodeKey(randomBytes(32)),
      me,
      device,
      askNewPassphrase: async () => assert.fail("a vault exists"),
      askRecoveryPassphrase: null,
      now: () => T0,
      sleep: approver.sleep,
    });
    assert.equal(got.how, "approved");
    assert.deepEqual(got.vaultKey, made.vaultKey);
  });

  it("creates the vault on the first machine, asking for the passphrase once", async () => {
    const drive = fakeDrive();
    const { me, device } = machine("first");
    let asked = 0;
    const got = await obtainVaultKey(drive, {
      me,
      device,
      askNewPassphrase: async () => {
        asked += 1;
        return PASSPHRASE;
      },
      askRecoveryPassphrase: null,
    });
    assert.equal(got.how, "created");
    assert.equal(got.existed, false);
    assert.equal(asked, 1);
    assert.deepEqual(names(drive), [KEYRING_NAME]);
  });

  it("a machine approved by another gets the key, and leaves no request and no grant behind", async () => {
    const drive = fakeDrive();
    const made = await createVault(drive, PASSPHRASE);
    const { me, device } = machine("m2");
    const seen = [];
    const approver = approveWhenAsked(drive, made.vaultKey, "m2");
    const got = await obtainVaultKey(drive, {
      me,
      device,
      askNewPassphrase: async () => assert.fail("a vault exists"),
      askRecoveryPassphrase: (_keyring, signal) =>
        new Promise((resolve) => signal.addEventListener("abort", () => resolve(null))),
      onJoin: async (request) => seen.push(request),
      now: () => T0,
      sleep: approver.sleep,
    });
    assert.equal(got.how, "approved");
    assert.deepEqual(got.vaultKey, made.vaultKey);
    assert.equal(seen.length, 1);
    assert.match(seen[0].code, /^\d{6}$/u);
    assert.equal(seen[0].askPassphrase, true);
    assert.deepEqual(names(drive), [KEYRING_NAME]);
  });

  it("the recovery passphrase can win the wait, and the request is withdrawn", async () => {
    const drive = fakeDrive();
    const made = await createVault(drive, PASSPHRASE);
    const { me, device } = machine("m2");
    const got = await obtainVaultKey(drive, {
      me,
      device,
      askNewPassphrase: async () => assert.fail("a vault exists"),
      askRecoveryPassphrase: async (keyring) => unlockKeyring(keyring, PASSPHRASE),
      sleep: noSleep,
    });
    assert.equal(got.how, "recovered");
    assert.deepEqual(got.vaultKey, made.vaultKey);
    assert.deepEqual(names(drive), [KEYRING_NAME], "the waiting for an approval ended with it");
  });

  it("a signal that fires while waiting withdraws the request and says aborted", async () => {
    const drive = fakeDrive();
    await createVault(drive, PASSPHRASE);
    const { me, device } = machine("m2");
    const stop = new AbortController();
    const got = await obtainVaultKey(drive, {
      me,
      device,
      askNewPassphrase: async () => assert.fail("a vault exists"),
      askRecoveryPassphrase: null,
      onJoin: async () => stop.abort(),
      signal: stop.signal,
      sleep: noSleep,
    });
    assert.equal(got.vaultKey, null);
    assert.equal(got.why, "aborted");
    assert.deepEqual(names(drive), [KEYRING_NAME], "Ctrl-C leaves no request in Drive");
  });

  it("a request nobody answers ends with its fifteen minutes, and is removed", async () => {
    const drive = fakeDrive();
    await createVault(drive, PASSPHRASE);
    const { me, device } = machine("m2");
    let clock = T0;
    const got = await obtainVaultKey(drive, {
      me,
      device,
      askNewPassphrase: async () => assert.fail("a vault exists"),
      askRecoveryPassphrase: null,
      now: () => clock,
      sleep: async (ms) => {
        clock += ms;
        // The wait is not a spin: each sleep is a real wait of the poll's length.
        assert.ok(ms >= GRANT_POLL_MS && ms <= GRANT_POLL_MAX_MS);
      },
    });
    assert.equal(got.why, "expired");
    assert.ok(clock - T0 >= REQUEST_TTL_MS && clock - T0 <= REQUEST_TTL_MS + GRANT_POLL_MAX_MS);
    assert.deepEqual(names(drive), [KEYRING_NAME]);
  });

  it("a passphrase prompt that throws is a failure of the join: the request is withdrawn first", async () => {
    const drive = fakeDrive();
    await createVault(drive, PASSPHRASE);
    const { me, device } = machine("m2");
    await assert.rejects(
      obtainVaultKey(drive, {
        me,
        device,
        askNewPassphrase: async () => assert.fail("a vault exists"),
        askRecoveryPassphrase: () => {
          throw new Error("no terminal");
        },
        sleep: noSleep,
      }),
      /no terminal/u,
    );
    assert.deepEqual(names(drive), [KEYRING_NAME]);
  });
});

describe("the wait for an approval", () => {
  /** A joiner's request in a vault, and what it needs to wait for it. */
  async function joining(drive, id = "m2", at = T0) {
    const { me, device } = machine(id);
    const request = await requestJoin(drive, { ...me, now: at });
    return { me, device, request };
  }
  const wait = (drive, j, extra = {}) =>
    waitForGrant(drive, {
      machine: j.me.machine,
      device: j.device,
      request: j.request,
      signal: new AbortController().signal,
      now: () => T0,
      sleep: noSleep,
      ...extra,
    });
  const asking = async (drive, j) =>
    (await pendingRequests(drive, { now: T0 })).find((one) => one.machine === j.me.machine);

  it("backs off: 3 s doubling to 30 s, not a look every 3 s for fifteen minutes", async () => {
    const drive = fakeDrive();
    const j = await joining(drive);
    const sleeps = [];
    let clock = T0;
    await wait(drive, j, {
      now: () => clock,
      sleep: async (ms) => {
        sleeps.push(ms);
        clock += ms;
      },
    });
    assert.deepEqual(sleeps.slice(0, 6), [3000, 6000, 12_000, 24_000, 30_000, 30_000]);
    assert.ok(sleeps.length < 40, `${sleeps.length} looks in fifteen minutes, not 300`);
  });

  it("opens a grant for its own request, then removes the grant, the request and any other grant: used once", async () => {
    const drive = fakeDrive();
    const key = randomBytes(32);
    const j = await joining(drive);
    assert.equal(await approve(drive, await asking(drive, j), key, { now: T0 }), "granted");
    // A second approver's grant for the same machine, written before the first was collected.
    drive.files.set("second", { ...[...drive.files.values()].find((f) => f.name === grantName("m2")), id: "second" });
    const got = await wait(drive, j);
    assert.deepEqual(got, { vaultKey: key, why: "granted" });
    assert.deepEqual(names(drive), [], "no grant, no second grant, no request");
  });

  it("does not open a grant that answered an earlier request of the same machine: no approval is carried over", async () => {
    const drive = fakeDrive();
    const key = randomBytes(32);
    const { me, device } = machine("m2");
    const first = await requestJoin(drive, { ...me, now: T0 });
    await approve(drive, (await pendingRequests(drive, { now: T0 }))[0], key, { now: T0 });
    // Nobody collected it. The same machine asks again, later, under a new request id.
    const second = await requestJoin(drive, { ...me, now: T0 + 60_000 });
    assert.notEqual(first.requestId, second.requestId);
    const sleeps = [];
    const got = await waitForGrant(drive, {
      machine: "m2",
      device,
      request: second,
      signal: new AbortController().signal,
      now: () => T0 + 60_000,
      sleep: async (ms) => {
        sleeps.push(ms);
        if (sleeps.length > 3) throw new Error("it kept waiting, as it should; stop the test");
      },
    }).catch((error) => error.message);
    assert.match(String(got), /kept waiting/u, "the old grant opened nothing, and the new request is still waiting");
    assert.ok(!names(drive).includes(grantName("m2")), "the stale grant was removed");
  });

  it("a grant past its request's fifteen minutes opens nothing", async () => {
    const drive = fakeDrive();
    const key = randomBytes(32);
    const j = await joining(drive);
    await approve(drive, await asking(drive, j), key, { now: T0 + 60_000 });
    const got = await wait(drive, j, { now: () => T0 + REQUEST_TTL_MS + 1 });
    assert.equal(got.vaultKey, null);
    assert.equal(got.why, "expired");
    assert.deepEqual(names(drive), [], "and the expired request and grant are gone");
  });

  it("a request taken away with no grant is a refusal, after two looks that agree", async () => {
    const drive = fakeDrive();
    const j = await joining(drive);
    assert.equal(await deny(drive, "m2"), true);
    let sleeps = 0;
    const got = await wait(drive, j, { sleep: async () => (sleeps += 1) });
    assert.deepEqual(got, { vaultKey: null, why: "refused" });
    assert.equal(sleeps, 1, "one look is not enough: the approver takes the request before writing the grant");
  });

  it("stops when the signal fires, and says aborted", async () => {
    const drive = fakeDrive();
    const j = await joining(drive);
    const stop = new AbortController();
    stop.abort();
    assert.deepEqual(await wait(drive, j, { signal: stop.signal }), { vaultKey: null, why: "aborted" });
  });
});

describe("approving", () => {
  it("lists a request with the code its own screen shows, and approves it once", async () => {
    const drive = fakeDrive();
    const key = randomBytes(32);
    const { me } = machine("m2");
    const asked = await requestJoin(drive, { ...me, now: T0 });
    const [request] = await pendingRequests(drive, { self: "m1", now: T0 });
    assert.equal(request.code, asked.code);
    assert.equal(request.requestId, asked.requestId);
    assert.equal(await approve(drive, request, key, { now: T0 }), "granted");
    assert.ok(!names(drive).includes(requestName("m2")), "the request is taken away first: approved once");
    assert.equal(await approve(drive, request, key, { now: T0 }), "already");
  });

  it("refuses a request that is gone, one that changed key since its code was compared, and an expired one", async () => {
    const key = randomBytes(32);
    const drive = fakeDrive();
    const { me } = machine("m2");
    await requestJoin(drive, { ...me, now: T0 });
    const [seen] = await pendingRequests(drive, { now: T0 });
    // Another key asks under the same machine id after the code was compared.
    await requestJoin(drive, { ...machine("m2").me, now: T0 + 1000 });
    assert.equal(await approve(drive, seen, key, { now: T0 + 1000 }), "changed");
    await deny(drive, "m2");
    assert.equal(await approve(drive, seen, key, { now: T0 + 1000 }), "gone");
    const late = fakeDrive();
    await requestJoin(late, { ...me, now: T0 });
    const [old] = await pendingRequests(late, { now: T0 });
    assert.equal(await approve(late, old, key, { now: T0 + REQUEST_TTL_MS + 1 }), "expired");
    assert.deepEqual(names(late), [], "an expired request is removed by the approver that finds it");
  });

  it("a grant is a request's alone: it ends when the request would have, and the next listing removes it", async () => {
    const drive = fakeDrive();
    const key = randomBytes(32);
    const { me } = machine("m2");
    await requestJoin(drive, { ...me, now: T0 });
    await approve(drive, (await pendingRequests(drive, { now: T0 }))[0], key, { now: T0 + 1000 });
    const grant = JSON.parse([...drive.files.values()].find((file) => file.name === grantName("m2")).text);
    assert.equal(grant.expiresAt, T0 + REQUEST_TTL_MS, "ends with the request, not fifteen minutes after approval");
    assert.deepEqual(await pendingRequests(drive, { now: T0 + 2000 }), []);
    assert.ok(names(drive).includes(grantName("m2")), "still there before its end");
    await pendingRequests(drive, { now: T0 + REQUEST_TTL_MS + 1 });
    assert.deepEqual(names(drive), [], "gone after it, though nobody collected it");
  });

  it("expired requests are removed when listed, and fresh ones kept", async () => {
    const drive = fakeDrive();
    await requestJoin(drive, { ...machine("old").me, now: T0 });
    await requestJoin(drive, { ...machine("new").me, now: T0 + REQUEST_TTL_MS });
    const listed = await pendingRequests(drive, { now: T0 + REQUEST_TTL_MS + 1 });
    assert.deepEqual(
      listed.map((one) => one.machine),
      ["new"],
    );
    assert.deepEqual(names(drive), [requestName("new")]);
  });

  it("does not list its own request among those to approve", async () => {
    const drive = fakeDrive();
    await requestJoin(drive, { ...machine("me").me, now: T0 });
    assert.deepEqual(await pendingRequests(drive, { self: "me", now: T0 }), []);
  });
});

describe("leaving the vault", () => {
  it("takes this machine's device record, request and grant out of Drive, and its journal only when asked", async () => {
    const drive = fakeDrive();
    const mine = machine("m1");
    await requestJoin(drive, { ...mine.me, now: T0 });
    await publishDevice(drive, { ...mine.me, now: T0 });
    await requestJoin(drive, { ...mine.me, now: T0 });
    await drive.create("journal-m1.json", "{}");
    await drive.create("journal-m2.json", "{}");
    await publishDevice(drive, { ...machine("m2").me, now: T0 });
    assert.equal(await leaveVault(drive, "m1"), 2, "the device record and a request it made after");
    assert.deepEqual(names(drive), [deviceName("m2"), "journal-m1.json", "journal-m2.json"]);
    assert.equal(await leaveVault(drive, "m1", { journal: true }), 1);
    assert.deepEqual(names(drive), ["device-m2.json", "journal-m2.json"], "another machine's files are untouched");
  });
});
