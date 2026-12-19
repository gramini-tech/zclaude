// Keeping a conversation on the account that holds its prompt cache.
//
// Anthropic's cache is per account. Moving a conversation to a different one
// rewrites it, and on an agentic turn cache reads are most of the input tokens,
// so a rotation in the middle of a task is expensive in a way that does not
// show up as an error anywhere. claude-rotate has no per-conversation pinning
// and names that as its cost; we can do better because the request body already
// carries enough to identify a conversation.
//
// The key is a hash of three things that are stable within a conversation and
// different between conversations:
//
//   system         Claude Code's prompt, which carries the working directory
//                  and the environment, so it scopes the key to a project
//   tool names     not the schemas, which are large and whose key order could
//                  change; the names scope it to the MCP server set
//   first user turn  scopes it to a conversation within that project
//
// The property that makes this the right key rather than a heuristic: after a
// compaction, `messages[0]` is rewritten, so the key changes and the binding is
// released. Compaction has *already* invalidated the prompt cache, so the key
// stops being valid at exactly the moment the thing it protects stops existing.
// No TTL tuning, no special case.
//
// An env-injected session id would be worse, not better. Claude Code reads
// ANTHROPIC_CUSTOM_HEADERS once at startup, so every conversation in one
// terminal would share a single value: coarser than this and no cheaper.

import { createHash } from "node:crypto";
import { mkdir, readFile, rename, writeFile } from "node:fs/promises";
import { dirname } from "node:path";

import { log } from "../logger.js";

/**
 * Anthropic's default cache lifetime. Past it there is nothing to stay near.
 * A request that asks for the one-hour cache gets a binding that long
 * (`cacheTtlOf`), so a conversation idle for ten minutes still finds its cache.
 */
export const DEFAULT_TTL_MS = 300_000;
const HOUR_MS = 3_600_000;

/**
 * How long this request's cached prefix lives: the longest `cache_control`
 * lifetime it asks for anywhere (system, tools, messages), five minutes when
 * it names none.
 * @param {object | null} body
 */
export function cacheTtlOf(body) {
  let longest = DEFAULT_TTL_MS;
  const visit = (blocks) => {
    if (!Array.isArray(blocks)) return;
    for (const block of blocks) {
      if (block?.cache_control?.ttl === "1h") longest = HOUR_MS;
      if (Array.isArray(block?.content)) visit(block.content);
    }
  };
  visit(body?.system);
  visit(body?.tools);
  visit(body?.messages);
  return longest;
}
/** A long-running router must not grow without bound for abandoned tabs. */
const MAX_ENTRIES = 2000;

/**
 * The conversation this request belongs to.
 *
 * @param {{systemText?: string, toolNames?: string[], firstUserText?: string}} request
 * @returns {string} sixteen hex characters, which is plenty to tell conversations apart
 */
export function conversationKey(request) {
  const parts = [
    "zclaude-router-1",
    typeof request?.systemText === "string" ? request.systemText : "",
    (request?.toolNames ?? []).join(","),
    request?.firstUserText ?? "",
  ];
  return createHash("sha256").update(parts.join("\u{0}")).digest("hex").slice(0, 16);
}

/**
 * A bounded map of conversation to the account or model that holds its cache.
 *
 * `file`, when given, keeps the bindings across a restart of the router: they
 * are loaded when it starts and written at most every `saveMs` while they
 * change, and once more by `save()` on the way down. A binding is the whole
 * reason a cache survives, so losing them all to a restart would make every
 * open conversation pay for its full context again.
 *
 * @param {{ttlMs?: number, max?: number, enabled?: boolean, file?: string | null, saveMs?: number}} [options]
 */
export function createAffinity({
  ttlMs: initialTtlMs = DEFAULT_TTL_MS,
  max = MAX_ENTRIES,
  enabled: initiallyEnabled = true,
  file = null,
  saveMs = 30_000,
} = {}) {
  // Settable while the router runs (configure, below), so a change to the
  // route table's affinity block takes effect without a restart.
  let ttlMs = initialTtlMs;
  let enabled = initiallyEnabled;
  /** @type {Map<string, {target: string, at: number, ttlMs: number}>} */
  const held = new Map();
  const forget = (key) => held.delete(key);
  let dirty = false;
  let timer = null;

  async function save() {
    if (!file || !dirty) return;
    dirty = false;
    try {
      await mkdir(dirname(file), { recursive: true, mode: 0o700 });
      const tmp = `${file}.${process.pid}.tmp`;
      await writeFile(tmp, JSON.stringify([...held]), { mode: 0o600 });
      await rename(tmp, file);
    } catch (error) {
      log.debug("router", "affinity not saved", { error });
    }
  }

  function changed() {
    dirty = true;
    if (!file || timer) return;
    timer = setTimeout(() => {
      timer = null;
      save().catch(() => {});
    }, saveMs);
    timer.unref?.();
  }

  return {
    /**
     * Take a reloaded table's settings. A binding already held keeps the
     * lifetime it was made with; turning affinity off stops new bindings and
     * lookups at once.
     * @param {{enabled?: boolean, ttlMs?: number} | undefined} settings
     */
    configure(settings) {
      const { enabled: on, ttlMs: life } = settings ?? {};
      if (typeof on === "boolean") enabled = on;
      if (Number.isFinite(life) && life > 0) ttlMs = life;
    },

    /** Read bindings a previous router left, dropping the expired. */
    async load(now = Date.now()) {
      if (!file) return 0;
      try {
        const parsed = JSON.parse(await readFile(file, "utf8"));
        const entries = Array.isArray(parsed) ? parsed : [];
        for (const [key, value] of entries) {
          const live = value && now - Number(value.at) <= Number(value.ttlMs ?? ttlMs);
          if (live && typeof key === "string" && typeof value?.target === "string") held.set(key, value);
        }
      } catch {
        // No file yet, or a torn one: start empty, which is what a cold router is.
      }
      return held.size;
    },

    save,

    /** Which account this conversation was last served by, if its cache still lives. */
    get(request, now = Date.now()) {
      if (!enabled) return null;
      const key = conversationKey(request);
      const found = held.get(key);
      if (!found) return null;
      if (now - found.at > (found.ttlMs ?? ttlMs)) {
        forget(key);
        changed();
        return null;
      }
      // Re-inserted so the map's own order is least-recently-used, which is
      // what the eviction below relies on.
      held.delete(key);
      held.set(key, found);
      return found.target;
    },

    /**
     * Remember where this conversation went, for as long as its cache lives.
     * Every successful response rebinds, which is also what slides the window:
     * Anthropic's cache lifetime restarts on each read.
     */
    bind(request, target, now = Date.now(), lifetimeMs = ttlMs) {
      if (!enabled || !target) return;
      const key = conversationKey(request);
      held.delete(key);
      held.set(key, { target, at: now, ttlMs: lifetimeMs });
      while (held.size > max) {
        const oldest = held.keys().next().value;
        if (oldest === undefined) break;
        held.delete(oldest);
      }
      changed();
    },

    /** Forget it, which a quota 429 does: that account can no longer serve it. */
    release(request) {
      if (!enabled) return;
      if (forget(conversationKey(request))) changed();
    },

    size() {
      return held.size;
    },
  };
}
