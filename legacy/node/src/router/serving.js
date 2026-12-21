// Which account and which model are answering right now, read from the ledger.
//
// The account a session started on is where it starts, not necessarily where
// its requests go: balanced mode spreads them, and sticky mode moves a session
// off its own account once that account is full. Every routed request is in
// the ledger with the session's starting profile and the Anthropic account
// that answered, so "in use" is read from there, by the CLI and the editor
// alike, and never kept anywhere else.

import { DEFAULT_TTL_MS } from "./affinity.js";
import { readRecentLedger } from "./ledger-file.js";

/**
 * How far back "now" reaches: the life of a default prompt cache, which is how
 * long the router keeps a conversation bound to the account that answered it.
 * A session not heard from in that long is bound nowhere.
 */
export const SERVING_WINDOW_MS = DEFAULT_TTL_MS;

/**
 * @typedef {object} Serving
 * @property {number} windowMs
 * @property {Array<{session: string | null, account: string, klass: string, at: number}>} accounts
 *   per starting profile, the Anthropic account that answered its latest request
 * @property {Array<{klass: string, via: string, model: string | null, at: number}>} models
 *   per class, the alternate (a local server, a Z.ai profile) that answered last
 */

/** Target kinds that are alternates rather than accounts. */
const ALTERNATE_KINDS = new Set(["endpoint", "zai"]);

/**
 * The view, from entries in any order. Only answered requests count: a refusal
 * says where a request did not go. A row without a `kind` predates these
 * fields and says neither, so it is left out.
 * @param {object[]} entries
 * @param {{now?: number, windowMs?: number}} [options]
 * @returns {Serving}
 */
export function servingFrom(entries, { now = Date.now(), windowMs = SERVING_WINDOW_MS } = {}) {
  const accounts = new Map();
  const models = new Map();
  const recent = entries
    .filter((entry) => entry && entry.at >= now - windowMs && entry.status >= 200 && entry.status < 300)
    .toSorted((a, b) => a.at - b.at);
  for (const entry of recent) {
    if (!entry.kind) continue;
    if (entry.account) {
      const session = entry.session ?? null;
      accounts.set(session ?? `account:${entry.account}`, {
        session,
        account: entry.account,
        klass: entry.klass,
        at: entry.at,
      });
    } else if (ALTERNATE_KINDS.has(entry.kind) && entry.via) {
      models.set(entry.klass, { klass: entry.klass, via: entry.via, model: entry.model ?? null, at: entry.at });
    }
  }
  return { windowMs, accounts: [...accounts.values()], models: [...models.values()] };
}

/**
 * The view from the ledger on disk.
 * @param {{env?: NodeJS.ProcessEnv, now?: number, windowMs?: number}} [options]
 * @returns {Promise<Serving>}
 */
export async function readServing({ env = process.env, now = Date.now(), windowMs = SERVING_WINDOW_MS } = {}) {
  const entries = await readRecentLedger({ env, since: now - windowMs });
  return servingFrom(entries, { now, windowMs });
}
