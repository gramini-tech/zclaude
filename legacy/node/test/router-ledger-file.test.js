// The one file every router appends to, and `router log` reads.

import assert from "node:assert/strict";
import { mkdir, readFile, stat, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { describe, it } from "node:test";

import { appendLedgerEntry, ledgerFilePath, readLedgerFile } from "../src/router/ledger-file.js";
import { tempHome } from "./helpers.js";

async function machine() {
  const home = await tempHome();
  const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude") };
  return { home, env, path: ledgerFilePath(env) };
}

const entry = (n, extra = "") => ({ at: n, klass: "sonnet", target: "vllm", status: 200, ms: n, note: extra });

describe("the shared ledger file", () => {
  it("lives under the zclaude home, in a directory only its owner can read", async () => {
    const { home, env, path } = await machine();
    try {
      assert.equal(path, join(home.dir, ".zclaude", "router", "ledger.jsonl"));
      await appendLedgerEntry(entry(1), { env });
      assert.equal((await stat(path)).mode & 0o777, 0o600);
      assert.equal((await stat(dirname(path))).mode & 0o777, 0o700);
    } finally {
      await home.cleanup();
    }
  });

  it("appends one JSON line per entry and reads them newest first", async () => {
    const { home, env, path } = await machine();
    try {
      for (const n of [1, 2, 3]) await appendLedgerEntry(entry(n), { env });
      assert.equal((await readFile(path, "utf8")).trim().split("\n").length, 3);
      const read = await readLedgerFile({ env });
      assert.deepEqual(
        read.map((one) => one.at),
        [3, 2, 1],
      );
    } finally {
      await home.cleanup();
    }
  });

  it("returns only the newest `limit`", async () => {
    const { home, env } = await machine();
    try {
      for (const n of [1, 2, 3, 4, 5]) await appendLedgerEntry(entry(n), { env });
      const read = await readLedgerFile({ env, limit: 2 });
      assert.deepEqual(
        read.map((one) => one.at),
        [5, 4],
      );
    } finally {
      await home.cleanup();
    }
  });

  it("is empty when nothing was ever written", async () => {
    const { home, env } = await machine();
    try {
      assert.deepEqual(await readLedgerFile({ env }), []);
    } finally {
      await home.cleanup();
    }
  });

  it("skips a torn line from a router killed mid-write and keeps the rest", async () => {
    const { home, env, path } = await machine();
    try {
      await appendLedgerEntry(entry(1), { env });
      await appendLedgerEntry(entry(2), { env });
      const text = await readFile(path, "utf8");
      await writeFile(path, `${text}{"at":3,"klass":"son`);
      const read = await readLedgerFile({ env });
      assert.deepEqual(
        read.map((one) => one.at),
        [2, 1],
      );
      // The next append starts a line of its own only if the torn one ended in
      // a newline; what matters here is that reading never throws.
      await appendLedgerEntry(entry(4), { env });
      assert.ok((await readLedgerFile({ env })).some((one) => one.at === 2));
    } finally {
      await home.cleanup();
    }
  });

  it("rotates past 2 MB: the full file becomes .1, a new one starts, and a read spans both", async () => {
    const { home, env, path } = await machine();
    try {
      await mkdir(dirname(path), { recursive: true });
      // One line of padding takes the file just past the limit.
      const padding = `${JSON.stringify(entry(1, "x".repeat(2 * 1024 * 1024)))}\n`;
      await writeFile(path, padding);
      await appendLedgerEntry(entry(2), { env });

      const rotated = await readFile(`${path}.1`, "utf8");
      assert.equal(rotated, padding, "the old file moved whole");
      assert.equal(
        (await readFile(path, "utf8")).trim().split("\n").length,
        1,
        "and the new one holds only the new entry",
      );

      const read = await readLedgerFile({ env });
      assert.deepEqual(
        read.map((one) => one.at),
        [2, 1],
        "newest first across both files",
      );
    } finally {
      await home.cleanup();
    }
  });

  it("does not rotate a file under the limit", async () => {
    const { home, env, path } = await machine();
    try {
      await appendLedgerEntry(entry(1, "x".repeat(1024 * 1024)), { env });
      await appendLedgerEntry(entry(2), { env });
      await assert.rejects(stat(`${path}.1`));
    } finally {
      await home.cleanup();
    }
  });

  it("replaces an earlier .1 on the next rotation, so two files is the most there ever is", async () => {
    const { home, env, path } = await machine();
    try {
      await mkdir(dirname(path), { recursive: true });
      const big = (n) => `${JSON.stringify(entry(n, "x".repeat(2 * 1024 * 1024)))}\n`;
      await writeFile(path, big(1));
      await appendLedgerEntry(entry(2), { env });
      await writeFile(path, big(3));
      await appendLedgerEntry(entry(4), { env });
      const read = await readLedgerFile({ env });
      assert.deepEqual(
        read.map((one) => one.at),
        [4, 3],
        "entries 1 and 2 are gone",
      );
    } finally {
      await home.cleanup();
    }
  });

  it("never throws when it cannot write", async () => {
    const { home, env, path } = await machine();
    try {
      // A directory where the file should be: appendFile fails, the request must not.
      await mkdir(path, { recursive: true });
      await assert.doesNotReject(appendLedgerEntry(entry(1), { env }));
    } finally {
      await home.cleanup();
    }
  });
});
