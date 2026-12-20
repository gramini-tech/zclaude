// Which account answers this request.
//
// The route table says where a class *may* go; this says which of those places
// can take it now. Two things keep it cheap and one keeps it correct.
//
// Cheap: the account snapshot comes from a timer, not from the request path.
// `inventory()` reads the registry, every Keychain item, the renewal state and
// the usage cache; doing that per request would be several `security`
// subprocesses and possibly a network call before a single byte moves. Ranking
// against a snapshot is microseconds.
//
// A penalty is a time-boxed skip held in memory. It is never a change to the
// registry: an account that hit its window at noon is fine again at five, and
// writing that down would outlive the fact.

import { log } from "../logger.js";
import { eligibility, rank } from "../accounts/rank.js";
import { inventory } from "../accounts/inventory.js";
import { getRegistered, listRegistered } from "../profiles/registry.js";
import { CLASS_ORDER, answersClass } from "../profiles/local.js";
import { keepShadow } from "../profiles/shadow.js";

/** How often the snapshot is refreshed when nothing forces it. */
export const SNAPSHOT_MS = 30_000;
/**
 * How long an endpoint's health check is trusted, and how long the check may
 * take. Thirty seconds bounds how late a server that went away (a VPN that
 * dropped) is noticed; two and a half covers a round trip over a slow VPN
 * (about 270 ms to the ml server) several times over, and is what a request
 * would otherwise wait on a dead TCP connect.
 */
export const ENDPOINT_HEALTH_MS = 30_000;
const ENDPOINT_PROBE_TIMEOUT_MS = 2500;

/**
 * Why an endpoint cannot take this request, or null when it can. A request
 * that needs tools goes only where tool calls are parsed; one that would not
 * fit the context goes elsewhere rather than earning a 400.
 * @param {{classes?: string[], tools?: boolean, contextWindow?: number | null}} endpoint
 * @param {{klass?: string, needsTools?: boolean, promptTokens?: () => number, maxTokens?: number} | null | undefined} request
 */
export function endpointRefusal(endpoint, request) {
  if (!request) return null;
  if (Array.isArray(endpoint.classes) && !endpoint.classes.includes(request.klass ?? "")) return "not for this class";
  if (request.needsTools && !endpoint.tools) return "the request uses tools, which this endpoint does not parse";
  const wanted = (request.promptTokens?.() ?? 0) + (request.maxTokens ?? 0);
  if (endpoint.contextWindow && wanted > endpoint.contextWindow)
    return `about ${wanted} tokens, past its ${endpoint.contextWindow}-token context`;
  return null;
}

/**
 * @typedef {object} Choice
 * @property {object | null} target the resolved target, with its record attached
 * @property {string | null} reason why this one, or why none
 * @property {object[]} rest the order to fall back through
 */

/**
 * @param {{env?: NodeJS.ProcessEnv, security?: object, fetchImpl?: typeof fetch, intervalMs?: number, inventoryImpl?: typeof inventory}} [deps]
 */
export function createSelector({
  env = process.env,
  security,
  fetchImpl,
  intervalMs = SNAPSHOT_MS,
  inventoryImpl = inventory,
} = {}) {
  /** @type {{accounts: object[], zai: string[], local: object[], records: Map<string, object>, at: number}} */
  let snapshot = { accounts: [], zai: [], local: [], records: new Map(), at: 0 };
  /**
   * What is sitting out: a name (the whole account or alternate), or a name and a class (an
   * account whose model-specific window is spent, still open to every other class).
   * @type {Map<string, {until: number, why: string, name: string, klass: string | null}>}
   */
  const penalties = new Map();
  const penaltyKey = (name, klass) => (klass ? `${name}\u{0}${klass}` : name);
  /** @type {Promise<void> | null} */
  let refreshing = null;
  /** @type {Map<string, {ok: boolean, at: number, check: Promise<boolean> | null, answered: boolean}>} */
  const health = new Map();
  /** The login each profile held at the last snapshot, so its shadow is written only when that changes. */
  const shadowed = new Map();

  /**
   * A refresh rotates a profile's token, which makes the shadow kept of its
   * own login (shadow.js) stale; the snapshot sees every change, so the shadow
   * is written again then, in the background, while the login is its own.
   */
  function keepShadows(accounts, records) {
    for (const one of accounts) {
      if (one.drifted || !one.loginTag || shadowed.get(one.name) === one.loginTag) continue;
      shadowed.set(one.name, one.loginTag);
      const record = records.get(one.name);
      if (record?.account) keepShadow(record, { env, security }).catch(() => shadowed.delete(one.name));
    }
  }

  /** Ask an endpoint for its model list once; concurrent askers share the one probe. */
  function probeEndpoint(entry, now) {
    const known = health.get(entry.name);
    if (known?.check) return known.check;
    const check = (async () => {
      let ok;
      try {
        ({ ok } = await (fetchImpl ?? fetch)(`${entry.url}/v1/models`, {
          signal: AbortSignal.timeout(ENDPOINT_PROBE_TIMEOUT_MS),
        }));
      } catch {
        ok = false;
      }
      health.set(entry.name, { ok, at: now, check: null, answered: true });
      if (!ok) log.info("router", "endpoint unreachable; skipping it for now", { endpoint: entry.name });
      return ok;
    })();
    // `answered` stays false until a first probe returns, so every request that
    // arrives during that first probe waits on it rather than reading "down".
    health.set(entry.name, { ok: known?.ok ?? false, at: known?.at ?? now, check, answered: known?.answered ?? false });
    return check;
  }

  /**
   * Whether an endpoint answered its model list lately. Only the first ask
   * waits on the probe; after that a request is answered from the last result
   * and a stale one is renewed in the background, so a server that went quiet
   * never holds a request for the probe's timeout. A server that is up by the
   * last probe but fails the request is penalised by the handler and passed
   * over, so the stale answer costs at most that one attempt.
   */
  function endpointUp(entry, now) {
    const known = health.get(entry.name);
    if (!known?.answered) return probeEndpoint(entry, now);
    if (now - known.at >= ENDPOINT_HEALTH_MS && !known.check) probeEndpoint(entry, now).catch(() => {});
    return known.ok;
  }

  async function expandEndpoint(entry, { now, excluded, request }) {
    if (penalised(entry.name, now) || excluded.has(entry.name)) return [];
    const refusal = endpointRefusal(entry, request);
    if (refusal) {
      log.debug("router", "endpoint passed over", { endpoint: entry.name, why: refusal });
      return [];
    }
    return (await endpointUp(entry, now)) ? [{ ...entry, record: null }] : [];
  }

  /**
   * Every alternate that can take this request: your own endpoints first
   * (in table order), then each Z.ai profile's GLM model, the fast one for
   * haiku-class work.
   */
  async function expandAlternates({ klass, now, excluded, request }) {
    const out = [];
    // A server answers its class and every class below it; for a request the
    // closest class goes first, so a haiku request tries a haiku-equivalent
    // model before a sonnet-equivalent one.
    const servers = snapshot.local
      .filter((server) => answersClass(server.equivalent, klass))
      .toSorted((a, b) => CLASS_ORDER.indexOf(a.equivalent) - CLASS_ORDER.indexOf(b.equivalent));
    for (const server of servers) {
      const target = {
        name: server.name,
        kind: "endpoint",
        url: server.url,
        model: server.model.id,
        contextWindow: server.model.contextWindow,
        tools: server.model.tools,
        classes: [klass],
      };
      out.push(...(await expandEndpoint(target, { now, excluded, request })));
    }
    for (const profile of snapshot.zai) {
      const name = `glm.${profile}`;
      if (penalised(name, now) || excluded.has(name)) continue;
      out.push({
        name,
        kind: "zai",
        zaiProfile: profile,
        model: klass === "haiku" ? "latest:fast" : "latest",
        record: null,
      });
    }
    return out;
  }

  /**
   * A profile's registry record from the snapshot taken with the accounts, so
   * a request reads no file. A profile registered since that snapshot is read
   * once from the registry rather than refused.
   */
  async function registeredRecord(name) {
    return snapshot.records.get(name) ?? (await getRegistered(name, env).catch(() => null));
  }

  async function refresh({ now = Date.now(), force = false } = {}) {
    if (!force && now - snapshot.at < intervalMs) return snapshot;
    if (refreshing) {
      await refreshing;
      return snapshot;
    }
    refreshing = (async () => {
      try {
        const [taken, registered] = await Promise.all([
          inventoryImpl({ env, security, fetchImpl, now, force }),
          listRegistered(env).catch(() => []),
        ]);
        // The Z.ai profiles ride the same timer as the accounts, so building
        // the alternates never reads the registry on the request path.
        const zai = registered.filter((record) => record.provider === "zai").map((record) => record.name);
        const local = registered.filter((record) => record.provider === "vllm");
        const records = new Map(registered.map((record) => /** @type {[string, object]} */ ([record.name, record])));
        snapshot = { accounts: taken.accounts ?? [], zai, local, records, at: now };
        keepShadows(snapshot.accounts, records);
      } catch (error) {
        // A snapshot that cannot be taken is not a reason to refuse traffic.
        // The last one stands, and a pinned target does not need one at all.
        log.warn("router", "account snapshot failed; keeping the last one", { error });
        snapshot = { ...snapshot, at: now };
      } finally {
        refreshing = null;
      }
    })();
    await refreshing;
    return snapshot;
  }

  /** One penalty entry, dropped once it has expired. */
  function held(key, now) {
    const entry = penalties.get(key);
    if (!entry) return null;
    if (entry.until <= now) {
      penalties.delete(key);
      return null;
    }
    return entry;
  }

  /**
   * Whether this account is sitting out, and until when: entirely, or (given
   * a class) for that class's own window.
   * @param {string} name
   * @param {number} now
   * @param {string | null} [klass]
   */
  function penalised(name, now, klass = null) {
    return held(name, now) ?? (klass ? held(penaltyKey(name, klass), now) : null);
  }

  /** When an account's own window for a class resets, from the snapshot, or null. */
  function scopedReset(name, klass, now) {
    const account = snapshot.accounts.find((one) => one.name === name);
    const window = (account?.windows?.scoped ?? []).find((one) => String(one.name).toLowerCase() === klass);
    const at = window ? Date.parse(window.resetsAt) : NaN;
    return Number.isFinite(at) && at > now ? at - now : null;
  }

  /**
   * Expand one table entry into the concrete targets it stands for.
   *
   * `profile: "auto"` becomes every eligible account in capacity order, which
   * is why a chain of `["work", "any"]` reads as "work first, then whoever has
   * room" without any extra concept.
   */
  /**
   * Whether the session's own account can still take this class: under the
   * ceiling, signed in and not sitting out. A session that names no profile,
   * or one this machine does not rank (a Z.ai key), keeps its own login.
   */
  function ownHasRoom(request, klass, now) {
    const own = request?.sessionProfile;
    if (!own) return true;
    if (penalised(own, now, klass)) return false;
    const account = snapshot.accounts.find((one) => one.name === own);
    return !account || eligibility(account, klass).ok;
  }

  async function expand(given, { klass, now, excluded, request, anthropic }) {
    // The session's slot becomes whichever account has the most room, ranked
    // by the same policy as Auto: always in balanced mode, and in sticky mode
    // once the session's own account is full or sitting out, so a session is
    // rotated off a spent account rather than handed its 429.
    const rotate = given.kind === "session" && (anthropic === "balanced" || !ownHasRoom(request, klass, now));
    const entry = rotate ? { ...given, kind: "anthropic", profile: "auto" } : given;
    if (entry.kind === "session") {
      if (penalised(entry.name, now) || excluded.has(entry.name)) return [];
      return [{ ...entry, record: null }];
    }
    if (entry.kind === "alternates") return expandAlternates({ klass, now, excluded, request });
    if (entry.kind === "zai") {
      // `excluded` as well as penalised: a target that has already refused this
      // request must not be offered again. Without this the chain never gets
      // past its first Z.ai entry, and a class whose first target has no key
      // stored exhausts against that one target instead of falling through.
      if (penalised(entry.name, now) || excluded.has(entry.name)) return [];
      return [{ ...entry, record: null }];
    }
    if (entry.profile !== "auto") {
      const record = await registeredRecord(entry.profile);
      if (!record) {
        // Named rather than skipped in silence: a route pointing at a profile
        // that was removed should say so, once, rather than look like an empty
        // fleet.
        log.warn("router", "a route names a profile that is not registered", { target: entry.name });
        return [];
      }
      if (penalised(entry.profile, now, klass) || excluded.has(entry.profile)) return [];
      return [{ ...entry, record }];
    }
    const ranked = rank(snapshot.accounts, klass);
    const out = [];
    for (const { account } of ranked) {
      const skip = penalised(account.name, now, klass) || excluded.has(account.name);
      if (skip) continue;
      const record = await registeredRecord(account.name);
      if (record) out.push({ ...entry, profile: account.name, record });
    }
    return out;
  }

  return {
    refresh,
    /** A profile's registry record, from the snapshot when it holds one. */
    record: registeredRecord,
    snapshot: () => ({
      ...snapshot,
      accounts: [...snapshot.accounts],
      zai: [...snapshot.zai],
      local: [...snapshot.local],
    }),

    /**
     * The ordered list of places this request could go, best first.
     *
     * An empty list means the class is exhausted, which is what the hold is
     * for. The affinity binding, when there is one, is moved to the front
     * rather than forced: it never overrides a pin and never resurrects an
     * account that is sitting out.
     *
     * @param {{candidates: object[], klass: string, now?: number, excluded?: Set<string>, prefer?: string | null, request?: object | null, anthropic?: string}} input
     * @returns {Promise<Choice>}
     */
    async choose({
      candidates,
      klass,
      now = Date.now(),
      excluded = new Set(),
      prefer = null,
      request = null,
      anthropic = "sticky",
    }) {
      const resolved = [];
      for (const entry of candidates)
        resolved.push(...(await expand(entry, { klass, now, excluded, request, anthropic })));
      if (resolved.length === 0) {
        return { target: null, reason: "nothing in this class's chain can take the request", rest: [] };
      }
      const preferredAt = prefer ? resolved.findIndex((one) => (one.record?.name ?? one.name) === prefer) : -1;
      if (preferredAt > 0) {
        // Keeping a conversation on the account that holds its prompt cache is
        // worth more than a slightly emptier account, so affinity wins ties and
        // near-ties by being moved rather than by being scored.
        const [bound] = resolved.splice(preferredAt, 1);
        resolved.unshift(bound);
      }
      const [best, ...rest] = resolved;
      return {
        target: best,
        reason: preferredAt > 0 ? "it already holds this conversation's cache" : "first in the chain that can take it",
        rest,
      };
    },

    /**
     * Fold a reading from a response's quota headers into the snapshot at
     * once, for the account that answered and any profile signed in to the
     * same account. The snapshot is otherwise refreshed every 30 seconds, and
     * an account crossing the ceiling would keep serving until then; with this
     * the request after the one that crossed it already goes elsewhere.
     * @param {string | null | undefined} name the profile that answered
     * @param {{fiveHour?: object | null, weekly?: object | null} | null | undefined} quota readQuotaHeaders' reading
     */
    observe(name, quota) {
      if (!name || !quota) return;
      const named = snapshot.accounts.find((one) => one.name === name);
      if (!named) return;
      const same = (one) =>
        one === named ||
        (Boolean(named.accountUuid) &&
          one.accountUuid === named.accountUuid &&
          one.organizationUuid === named.organizationUuid);
      const fold = (one) => ({
        ...one,
        windows: {
          ...one.windows,
          fiveHour: quota.fiveHour ?? one.windows?.fiveHour ?? null,
          weekly: quota.weekly ?? one.windows?.weekly ?? null,
          scoped: one.windows?.scoped ?? [],
        },
      });
      snapshot = { ...snapshot, accounts: snapshot.accounts.map((one) => (same(one) ? fold(one) : one)) };
    },

    /**
     * Sit an account out for a while, with the reason kept for the status
     * page. With a class, only that class sits out (the account's own window
     * for that model is spent), until the given time or, when none was given,
     * until that window resets by the snapshot, else for half an hour.
     * @param {string | null | undefined} name
     * @param {{untilMs?: number | null, why: string, now?: number, klass?: string | null}} options
     */
    penalise(name, { untilMs, why, now = Date.now(), klass = null }) {
      if (!name) return;
      const forMs = klass ? (untilMs ?? scopedReset(name, klass, now) ?? 30 * 60_000) : (untilMs ?? 0);
      penalties.set(penaltyKey(name, klass), { until: now + Math.max(0, forMs), why, name, klass });
      log.info("router", klass ? "account sitting out for one model" : "account sitting out", {
        name,
        klass,
        forMs,
        why,
      });
    },

    /** What is sitting out and why, for `router status` and the page. */
    sittingOut(now = Date.now()) {
      const out = [];
      for (const [key] of penalties) {
        const entry = held(key, now);
        if (entry) out.push({ name: entry.name, klass: entry.klass, until: entry.until, why: entry.why });
      }
      return out;
    },
  };
}
