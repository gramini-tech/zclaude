// Every router's requests, in one file.
//
// A router lives in whichever zclaude started it: `zclaude router serve`, or
// each routed session's own when none is shared. Their in-memory ledgers die
// with them, so each also appends what it served here, and `router log` reads
// this one file: one record of where every request went, from every session.
//
// Bounded by rotation: past ROTATE_BYTES the file becomes `.1` (replacing the
// previous `.1`) and a new one starts, so the two together never pass twice
// that. Metadata only, as the in-memory ledger: class, target, model, status,
// time and token counts. Never a prompt, never a response.

import { appendFile, mkdir, readFile, rename, stat } from "node:fs/promises";
import { dirname, join } from "node:path";

import { zclaudeHome } from "../config.js";
import { log } from "../logger.js";

/**
 * 2 MB is about ten thousand entries at ~200 bytes each, weeks of heavy use;
 * the rotated copy doubles that. Enough to answer "where did today's requests
 * go" and never enough to matter on a disk.
 */
const ROTATE_BYTES = 2 * 1024 * 1024;

export function ledgerFilePath(env = process.env) {
  return join(zclaudeHome(env), "router", "ledger.jsonl");
}

/** Append one entry. Never throws: a log that cannot be written is not a failed request. */
export async function appendLedgerEntry(entry, { env = process.env } = {}) {
  const path = ledgerFilePath(env);
  try {
    await mkdir(dirname(path), { recursive: true, mode: 0o700 });
    const size = await stat(path)
      .then((info) => info.size)
      .catch(() => 0);
    if (size > ROTATE_BYTES) await rename(path, `${path}.1`).catch(() => {});
    await appendFile(path, `${JSON.stringify(entry)}\n`, { mode: 0o600 });
  } catch (error) {
    log.debug("router", "ledger entry not written", { error });
  }
}

/** The most recent entries first, from the rotated copy and the current file. */
export async function readLedgerFile({ env = process.env, limit = 50 } = {}) {
  const path = ledgerFilePath(env);
  const texts = await Promise.all([`${path}.1`, path].map((file) => readFile(file, "utf8").catch(() => "")));
  const entries = [];
  for (const line of texts.join("").split("\n")) {
    if (!line.trim()) continue;
    try {
      entries.push(JSON.parse(line));
    } catch {
      // A torn last line from a router killed mid-write is skipped, not fatal.
    }
  }
  return entries.slice(-limit).toReversed();
}
