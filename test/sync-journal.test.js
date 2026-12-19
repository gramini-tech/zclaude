/* eslint-disable unicorn/max-nested-calls -- test idioms: hooks assign per-test state, fakes record calls in one line, and a timer or a global is patched by assignment */
// The sync journal: stamps that order themselves across machines with
// disagreeing clocks, a merge that lands every machine on one state, and the
// file a machine uploads.

import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { describe, it } from "node:test";

import { BadCiphertext, seal } from "../src/sync/crypto.js";
import {
  TOMBSTONE_DAYS,
  compact,
  compareStamps,
  createClock,
  emptyJournal,
  journalName,
  merge,
  openJournal,
  record,
  sealJournal,
} from "../src/sync/journal.js";

const DAY = 86_400_000;

describe("compareStamps", () => {
  it("orders by wall time, then counter, then machine id", () => {
    assert.ok(compareStamps([10, 0, "b"], [20, 0, "a"]) < 0, "older wall time first");
    assert.ok(compareStamps([20, 0, "a"], [10, 0, "b"]) > 0);
    assert.ok(compareStamps([10, 1, "b"], [10, 0, "a"]) > 0, "same wall time: the larger counter is newer");
    assert.ok(compareStamps([10, 0, "b"], [10, 1, "a"]) < 0);
    assert.equal(compareStamps([10, 0, "a"], [10, 0, "a"]), 0);
    assert.equal(compareStamps([10, 0, "a"], [10, 0, "b"]), -1, "the machine id breaks a tie");
    assert.equal(compareStamps([10, 0, "b"], [10, 0, "a"]), 1);
  });

  it("sorts a list oldest first whatever order it came in", () => {
    const stamps = [
      [5, 0, "c"],
      [5, 0, "a"],
      [9, 0, "z"],
      [5, 2, "a"],
    ];
    assert.deepEqual(stamps.toSorted(compareStamps), [
      [5, 0, "a"],
      [5, 0, "c"],
      [5, 2, "a"],
      [9, 0, "z"],
    ]);
  });
});

describe("createClock", () => {
  it("never issues a stamp older than the last one, even when the wall clock goes backwards", () => {
    const clock = createClock("m");
    assert.deepEqual(clock.tick(5000), [5000, 0, "m"]);
    assert.deepEqual(clock.tick(4000), [5000, 1, "m"], "a clock set back: the wall holds, the counter moves");
    assert.deepEqual(clock.tick(5000), [5000, 2, "m"]);
    assert.deepEqual(clock.tick(6000), [6000, 0, "m"], "a later time starts the counter again");
    for (let index = 0; index < 5; index += 1) assert.deepEqual(clock.tick(1), [6000, index + 1, "m"]);
    assert.deepEqual(clock.last(), [6000, 5, "m"]);
  });

  it("outranks a stamp it has observed from another machine, and ignores an older one", () => {
    const clock = createClock("m");
    clock.observe([9000, 3, "other"]);
    assert.deepEqual(clock.tick(1000), [9000, 4, "m"]);
    clock.observe([10, 90, "other"]);
    assert.deepEqual(clock.tick(1000), [9000, 5, "m"]);
    clock.observe(null);
    clock.observe("not a stamp");
    assert.deepEqual(clock.tick(1000), [9000, 6, "m"]);
  });

  it("resumes from the last stamp it issued, as saved in the sync state", () => {
    const clock = createClock("m", [7000, 2, "m"]);
    assert.deepEqual(clock.tick(1000), [7000, 3, "m"]);
  });
});

describe("record", () => {
  it("adds a write without touching the journal it was given, and keeps a deletion as null", () => {
    const empty = emptyJournal("a", "Alpha");
    const first = record(empty, "active", "one", [10, 0, "a"]);
    assert.deepEqual(empty.entries, {});
    assert.equal(first.updatedAt, new Date(10).toISOString());
    assert.equal(first.machine, "a");
    assert.equal(first.label, "Alpha");
    const second = record(first, "active", null, [20, 0, "a"]);
    assert.equal(second.entries.active.value, null);
    assert.equal(first.entries.active.value, "one", "the earlier journal is unchanged");
    assert.equal(record(first, "router", undefined, [30, 0, "a"]).entries.router.value, null);
  });
});

describe("merge", () => {
  const journals = [
    {
      ...emptyJournal("a", "Alpha"),
      entries: { active: { h: [10, 0, "a"], value: "one" }, left: { h: [50, 0, "a"], value: "a's" } },
    },
    { ...emptyJournal("b", "Beta"), entries: { active: { h: [30, 0, "b"], value: "three" } } },
    {
      ...emptyJournal("c"),
      entries: { active: { h: [20, 0, "c"], value: "two" }, other: { h: [5, 0, "c"], value: "c's" } },
    },
  ];

  it("picks the largest stamp per key across three journals, in whatever order they are read", () => {
    const expected = [
      ["active", { h: [30, 0, "b"], value: "three", machine: "b" }],
      ["left", { h: [50, 0, "a"], value: "a's", machine: "a" }],
      ["other", { h: [5, 0, "c"], value: "c's", machine: "c" }],
    ];
    const orders = [
      [0, 1, 2],
      [0, 2, 1],
      [1, 0, 2],
      [1, 2, 0],
      [2, 0, 1],
      [2, 1, 0],
    ];
    for (const order of orders) {
      const winners = merge(order.map((index) => journals[index]));
      assert.deepEqual(
        [...winners].toSorted(([x], [y]) => x.localeCompare(y)),
        expected,
      );
    }
  });

  it("lets a deletion win when it is the newest write, and an older value win over it otherwise", () => {
    const kept = { ...emptyJournal("a"), entries: { "profile/lab": { h: [10, 0, "a"], value: { provider: "vllm" } } } };
    const gone = { ...emptyJournal("b"), entries: { "profile/lab": { h: [20, 0, "b"], value: null } } };
    assert.deepEqual(merge([kept, gone]).get("profile/lab"), { h: [20, 0, "b"], value: null, machine: "b" });
    const stale = { ...emptyJournal("c"), entries: { "profile/lab": { h: [5, 0, "c"], value: null } } };
    assert.deepEqual(merge([stale, kept]).get("profile/lab").value, { provider: "vllm" });
  });

  it("breaks a tie on the machine id, and skips an entry with no stamp", () => {
    const tied = merge([
      { ...emptyJournal("b"), entries: { k: { h: [10, 0, "b"], value: "b" } } },
      { ...emptyJournal("a"), entries: { k: { h: [10, 0, "a"], value: "a" }, bad: { value: "x" } } },
    ]);
    assert.equal(tied.get("k").value, "b");
    assert.equal(tied.has("bad"), false);
    assert.deepEqual(merge([null, undefined, {}]), new Map());
  });
});

describe("compact", () => {
  const now = 100 * DAY;
  const journal = {
    ...emptyJournal("a"),
    entries: {
      old: { h: [now - (TOMBSTONE_DAYS + 1) * DAY, 0, "a"], value: null },
      recent: { h: [now - (TOMBSTONE_DAYS - 1) * DAY, 0, "a"], value: null },
      edge: { h: [now - TOMBSTONE_DAYS * DAY, 0, "a"], value: null },
      value: { h: [0, 0, "a"], value: "kept whatever its age" },
      zero: { h: [0, 0, "a"], value: null },
    },
  };

  it("drops deletions older than TOMBSTONE_DAYS and keeps newer ones and every value", () => {
    const kept = compact(journal, now);
    assert.deepEqual(
      Object.keys(kept.entries).toSorted((a, b) => a.localeCompare(b, "en")),
      ["edge", "recent", "value"],
    );
    assert.equal(kept.machine, "a");
    assert.ok(journal.entries.old, "the input still has its old tombstone: compact changes nothing in place");
    assert.deepEqual(Object.keys(compact(emptyJournal("a"), now).entries), []);
  });
});

describe("sealJournal and openJournal", () => {
  const vaultKey = randomBytes(32);

  it("round-trips a journal, as ciphertext that names its machine and nothing else", () => {
    const journal = record(record(emptyJournal("a", "Alpha"), "active", "one", [10, 0, "a"]), "router", { on: true }, [
      11,
      0,
      "a",
    ]);
    const text = sealJournal(journal, vaultKey);
    const stored = JSON.parse(text);
    assert.equal(stored.v, 1);
    assert.equal(stored.machine, "a");
    assert.equal(text.includes("Alpha"), false);
    assert.equal(text.includes("active"), false);
    assert.deepEqual(openJournal(text, vaultKey), journal);
    assert.equal(journalName("a"), "journal-a.json");
  });

  it("refuses a journal sealed under another vault's key", () => {
    const text = sealJournal(emptyJournal("a"), vaultKey);
    assert.throws(() => openJournal(text, randomBytes(32)), BadCiphertext);
  });

  it("refuses one whose sealed machine differs from the outer one", () => {
    const alpha = record(emptyJournal("alpha", "Alpha"), "active", "one", [10, 0, "alpha"]);
    // The outer file claims another machine, while the sealed part is alpha's.
    const swapped = JSON.stringify({ v: 1, machine: "beta", sealed: JSON.parse(sealJournal(alpha, vaultKey)).sealed });
    assert.throws(() => openJournal(swapped, vaultKey), BadCiphertext, "the file's name is the seal's data");
    // Sealed under beta's name, so the seal opens, and still alpha's inside.
    const forged = JSON.stringify({
      v: 1,
      machine: "beta",
      sealed: seal(vaultKey, JSON.stringify(alpha), journalName("beta")),
    });
    assert.throws(() => openJournal(forged, vaultKey), /not in the format this zclaude reads/u);
  });

  it("refuses what is not a version-1 journal", () => {
    const text = sealJournal({ ...emptyJournal("a"), v: 2 }, vaultKey);
    assert.throws(() => openJournal(text, vaultKey), /not in the format this zclaude reads/u);
    assert.throws(() => openJournal("{not json", vaultKey), SyntaxError);
    assert.throws(() => openJournal("null", vaultKey), TypeError);
  });
});
