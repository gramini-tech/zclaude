// The merge table of tmp/sync-fsm.md section 2, one case per row, and what a
// machine holds at the end of any number of rounds in any order.

import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { after, before, describe, it } from "node:test";

import { listRegistered, putRegistered, removeRegistered } from "../src/profiles/registry.js";
import { WrongVaultKey, decide, hashOf, profileIdentity, syncRound } from "../src/sync/engine.js";
import { createKeyring } from "../src/sync/crypto.js";
import { compact, emptyJournal, record, sealJournal } from "../src/sync/journal.js";
import { writeSecret } from "../src/sync/secrets.js";
import { fakeDrive } from "./sync-fixtures.js";
import { isolatedEnv } from "./helpers.js";

const T0 = 1_800_000_000_000;
const stamp = (wall, machine = "m") => [wall, 0, machine];
const A = { provider: "anthropic", share: { config: false, history: false }, account: { accountUuid: "acc-1" } };
const B = { ...A, account: { accountUuid: "acc-2" } };
const EDITED = { ...A, label: "edited" };

/** The agreed record of a value this machine last settled on. */
const agreedOn = (value, h = stamp(T0)) => ({ h, hash: hashOf(value) });

describe("the merge table, one case per row", () => {
  it("row 1: both hold the same value: agree (and nothing to do when that is already what was agreed)", () => {
    assert.equal(decide({ winner: { h: stamp(T0 + 1, "o"), value: A }, mine: A, agreed: null }), "agree");
    const agreed = agreedOn(A, stamp(T0, "o"));
    assert.equal(decide({ winner: { h: agreed.h, value: A }, mine: A, agreed }), null);
  });

  it("row 2: changed elsewhere, unchanged here: apply the changed value", () => {
    assert.equal(decide({ winner: { h: stamp(T0 + 1, "o"), value: EDITED }, mine: A, agreed: agreedOn(A) }), "apply");
  });

  it("row 3: deleted elsewhere, unchanged here: apply the tombstone (it deletes here)", () => {
    assert.equal(decide({ winner: { h: stamp(T0 + 1, "o"), value: null }, mine: A, agreed: agreedOn(A) }), "apply");
  });

  it("row 4: changed here, unchanged elsewhere: push this machine's value", () => {
    const agreed = agreedOn(A, stamp(T0, "o"));
    assert.equal(decide({ winner: { h: agreed.h, value: A }, mine: EDITED, agreed }), "push");
  });

  it("row 5: changed here and elsewhere: push, the change made here wins", () => {
    assert.equal(decide({ winner: { h: stamp(T0 + 1, "o"), value: B }, mine: EDITED, agreed: agreedOn(A) }), "push");
  });

  it("row 6: deleted here, unchanged elsewhere: push a tombstone", () => {
    const agreed = agreedOn(A, stamp(T0, "o"));
    assert.equal(decide({ winner: { h: agreed.h, value: A }, mine: null, agreed }), "push");
  });

  it("row 7: deleted here, edited elsewhere: apply (the edit revives what was deleted here)", () => {
    assert.equal(
      decide({ winner: { h: stamp(T0 + 1, "o"), value: EDITED }, mine: null, agreed: agreedOn(A) }),
      "apply",
    );
  });

  it("row 8: a join, a value only this machine has: push it", () => {
    assert.equal(decide({ winner: null, mine: A, agreed: null }), "push");
  });

  it("row 9: a join, deleted elsewhere before it was ever seen here: push (the deletion does not reach it)", () => {
    assert.equal(decide({ winner: { h: stamp(T0, "o"), value: null }, mine: A, agreed: null }), "push");
  });

  it("row 10: a join, the same profile name and the same Claude account: apply the vault's", () => {
    assert.equal(
      decide({ key: "profile/work", winner: { h: stamp(T0), value: EDITED }, mine: A, agreed: null }),
      "apply",
    );
  });

  it("row 11: a join, the same profile name and another Claude account: rename (this machine's moves aside)", () => {
    assert.equal(decide({ key: "profile/work", winner: { h: stamp(T0), value: B }, mine: A, agreed: null }), "rename");
  });

  it("row 12: a join, any other key: apply (the vault's state is what joining asks for)", () => {
    assert.equal(decide({ key: "router", winner: { h: stamp(T0), value: B }, mine: A, agreed: null }), "apply");
  });

  it("row 13: a join, nothing here, a value in the vault: apply", () => {
    assert.equal(decide({ winner: { h: stamp(T0), value: A }, mine: null, agreed: null }), "apply");
  });

  it("row 14: nothing anywhere, or a deletion of something never held: nothing to do", () => {
    assert.equal(decide({ winner: null, mine: null, agreed: null }), null);
    assert.equal(decide({ winner: { h: stamp(T0), value: null }, mine: null, agreed: null }), null);
    assert.equal(decide({ winner: null, mine: null, agreed: agreedOn(A) }), null);
  });
});

describe("who a Z.ai profile belongs to", () => {
  const ZAI = { provider: "zai", share: { config: false, history: false }, label: "glm" };
  const key = (email) => ({ kind: "zai", apiKey: "k", email });

  it("is the email of its synced key, where the record alone said nothing", () => {
    assert.equal(profileIdentity(ZAI), null);
    assert.equal(profileIdentity(ZAI, key("a@x.io")), "zai:a@x.io");
    assert.equal(profileIdentity({ ...ZAI, provider: "vllm", url: "http://h:1", model: { id: "m" } }), "http://h:1|m");
  });

  it("row 11 for Z.ai: another account's key under the same name is a rename, so a profile is not overwritten", () => {
    const winner = { h: stamp(T0), value: { ...ZAI, label: "theirs" } };
    const mineSecret = key("here@x.io");
    const winnerSecret = key("there@x.io");
    assert.equal(decide({ key: "profile/glm", winner, mine: ZAI, agreed: null, mineSecret, winnerSecret }), "rename");
  });

  it("row 10 for Z.ai: the same account's key, or one side without an email, is compared by provider and applies", () => {
    const winner = { h: stamp(T0), value: { ...ZAI, label: "theirs" } };
    const same = { key: "profile/glm", winner, mine: ZAI, agreed: null };
    assert.equal(decide({ ...same, mineSecret: key("a@x.io"), winnerSecret: key("a@x.io") }), "apply");
    assert.equal(decide({ ...same, mineSecret: key("a@x.io"), winnerSecret: null }), "apply");
  });
});

describe("machines running rounds in any order", () => {
  const LINUX = "linux";
  const NAMES = ["a", "b", "c", "d"];
  const vaultKey = randomBytes(32);
  const drive = fakeDrive();
  let top;
  /** Three machines, each with its own home, every round on the same Drive. */
  const machines = [];

  before(async () => {
    top = await mkdtemp(join(tmpdir(), "zclaude-sync-converge-"));
    for (const name of ["mini", "air", "lt2"]) {
      const env = isolatedEnv(join(top, name));
      await writeSecret("vault", vaultKey.toString("base64"), { env, platform: LINUX });
      machines.push({ name, env });
    }
  });
  after(async () => rm(top, { recursive: true, force: true }));

  /** A small deterministic generator, so a failure replays. */
  function rng(seed) {
    let state = seed;
    return (n) => {
      state = (state * 1_103_515_245 + 12_345) % 2 ** 31;
      return state % n;
    };
  }

  const profile = (name, label) => ({
    name,
    provider: "vllm",
    url: "http://127.0.0.1:8003",
    network: "lan",
    model: { id: "qwen", contextWindow: 1, tools: true },
    label,
    share: { config: false, history: false },
  });

  /** What a machine holds: each profile's label, or null where it has none. */
  async function held(machine) {
    const records = await listRegistered(machine.env);
    return Object.fromEntries(
      NAMES.map((name) => [name, records.find((record) => record.name === name)?.label ?? null]),
    );
  }

  it("converge to the same profiles and labels after random adds, edits, deletes and joins", async () => {
    const pick = rng(20_261_219);
    const round = (machine) =>
      syncRound({ drive, env: machine.env, platform: LINUX, now: () => T0 + pick(1_000_000), vaultKey });
    let pushes = 0;
    for (let step = 0; step < 24; step += 1) {
      const machine = machines[pick(machines.length)];
      const name = NAMES[Math.floor(pick(2 ** 20) / 2 ** 18)];
      if (pick(3) === 0) await removeRegistered(name, machine.env);
      else await putRegistered(profile(name, `v${step}`), machine.env);
      pushes += (await round(machine)).pushed.length;
    }
    assert.ok(pushes > 10, `the walk pushed ${pushes} changes`);
    // Everyone hears everything: two rounds each, in an arbitrary order.
    for (const machine of [machines[2], machines[0], machines[1], machines[1], machines[2], machines[0]])
      await round(machine);
    const views = await Promise.all(machines.map(held));
    assert.equal(
      new Set(views.map((view) => JSON.stringify(view))).size,
      1,
      `they differ: ${views.map(JSON.stringify).join(" | ")}`,
    );
    for (const machine of machines) {
      const last = await round(machine);
      assert.equal(last.pushed.length, 0, `${machine.name} still had a change to push`);
      assert.equal(last.applied.length, 0, `${machine.name} applied again what it had agreed`);
    }
  });
});

describe("a vault that was made again", () => {
  const LINUX = "linux";
  let top;
  before(async () => {
    top = await mkdtemp(join(tmpdir(), "zclaude-sync-remade-"));
  });
  after(async () => rm(top, { recursive: true, force: true }));

  /** A journal another machine wrote under `key`, in a Drive whose keyring is `keyring`. */
  async function vaultOf(key, keyring) {
    const drive = fakeDrive();
    await drive.create("keyring.json", JSON.stringify(keyring));
    const journal = record(emptyJournal("other", "other"), "active", "work", [T0, 0, "other"]);
    await drive.create("journal-other.json", sealJournal(compact(journal, T0), key));
    return drive;
  }

  it("is said, not silently skipped: a machine holding the old key is told to turn sync off and on", async () => {
    const env = isolatedEnv(join(top, "stale"));
    const oldKey = randomBytes(32);
    const made = await createKeyring("a long recovery passphrase");
    const drive = await vaultOf(made.vaultKey, made.keyring);
    await assert.rejects(syncRound({ drive, env, platform: LINUX, vaultKey: oldKey }), WrongVaultKey);
    await assert.rejects(syncRound({ drive, env, platform: LINUX, vaultKey: oldKey }), /sync off/u);
  });

  it("is not said for a journal that merely does not open under the right key (a torn upload): the others sync", async () => {
    const env = isolatedEnv(join(top, "torn"));
    const made = await createKeyring("a long recovery passphrase");
    const drive = await vaultOf(made.vaultKey, made.keyring);
    await drive.create("journal-torn.json", "{not json");
    await writeSecret("vault", made.vaultKey.toString("base64"), { env, platform: LINUX });
    const round = await syncRound({ drive, env, platform: LINUX });
    assert.ok(round.machines.includes("other"));
  });
});
