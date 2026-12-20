// Being the router: assembling its parts. `zclaude router serve`, which the
// service manager runs (router/daemon.js), holds the process; where it is and
// how a launch reaches it are router/state.js's.

import { rm, stat } from "node:fs/promises";
import { hostname } from "node:os";
import { join } from "node:path";

import { zaiConfig } from "../config.js";
import { log } from "../logger.js";
import { defaultLoginRecord, observeUsage } from "../usage/index.js";
import { appendLedgerEntry } from "./ledger-file.js";
import { listModels, resolveModel } from "./catalogue.js";
import { HOST, loadRouterConfig, routerConfigPath } from "./config.js";
import { createAffinity } from "./affinity.js";
import { createLedger } from "./ledger.js";
import { createSelector } from "./select.js";
import { createMoveWatch } from "./moves.js";
import { createTokenCache } from "./credentials.js";
import { createControl } from "./control.js";
import { startRouter } from "./server.js";
import { invalidateLaunchTable } from "../launch-table.js";
import { probe, routerDir, routerToken, writeRouterState } from "./state.js";

/** Least a percentage must move before it is worth a write. */
const OBSERVE_STEP = 1;
/** And how often it is written when it barely moves at all. */
const OBSERVE_MS = 30_000;

/**
 * `observeUsage`, but not on every single response.
 *
 * These headers arrive on every answer, and an agentic session produces several
 * a second. Writing each one means a lock acquire, a read and a rewrite of
 * `usage.json` per request, against a file the menu, the watcher and the editor
 * extension all share. The numbers move slowly enough that a percentage point
 * or half a minute is plenty of resolution, and skipping the rest costs nothing
 * anybody can see.
 */
export function throttledObserver(impl = observeUsage) {
  /** @type {Map<string, {at: number, fiveHour: number | null, weekly: number | null}>} */
  const last = new Map();
  return (record, reading, options = {}) => {
    const now = options.now ?? Date.now();
    const profile = record?.name;
    const seen = last.get(profile);
    const fiveHour = reading?.fiveHour?.pct ?? null;
    const weekly = reading?.weekly?.pct ?? null;
    const moved =
      !seen ||
      Math.abs((fiveHour ?? 0) - (seen.fiveHour ?? 0)) >= OBSERVE_STEP ||
      Math.abs((weekly ?? 0) - (seen.weekly ?? 0)) >= OBSERVE_STEP;
    if (!moved && now - seen.at < OBSERVE_MS) return Promise.resolve(null);
    last.set(profile, { at: now, fiveHour, weekly });
    return impl(record, reading, options);
  };
}

/**
 * Everything one request needs, built once per router.
 *
 * The account snapshot is refreshed on a timer rather than per request, and
 * the timer is unref'd so it never keeps a process alive on its own.
 */
function buildDeps({ env, config, security, fetchImpl, ledger }) {
  const selector = createSelector({ env, security, fetchImpl });
  const tokens = createTokenCache({ env, security, fetchImpl });
  const affinity = createAffinity({
    enabled: config.affinity.enabled,
    ttlMs: config.affinity.ttlMs,
    file: join(routerDir(env), "affinity.json"),
  });
  const timer = setInterval(() => {
    selector.refresh({ now: Date.now() }).catch((error) => log.debug("router", "snapshot refresh failed", { error }));
  }, 30_000);
  timer.unref?.();

  return {
    deps: {
      config,
      selector,
      tokens,
      affinity,
      ledger,
      fetchImpl,
      // Free telemetry: a routed response carries this account's own quota
      // headers, so the usage endpoint becomes the fallback rather than the
      // only source.
      observeUsage: throttledObserver(),
      // A passed-through session names its profile; its readings are filed
      // under the account that profile (or the default login) holds.
      recordForProfile: (name) =>
        !name || name === "claude" ? Promise.resolve(defaultLoginRecord(env)) : selector.record(name),
      // Sessions moved to an account in another organization: said each time, with how it went.
      moves: createMoveWatch({
        orgOf: (name) => {
          const account = selector.snapshot().accounts.find((one) => one.name === name);
          return account?.organizationUuid
            ? { id: account.organizationUuid, name: account.organization ?? null }
            : null;
        },
      }),
      catalogue: {
        list: (options) => listModels({ security, fetchImpl, ...options }),
        resolve: resolveModel,
      },
      bases: { anthropicBase: "https://api.anthropic.com", zaiBase: zaiConfig(env).anthropicBase },
    },
    selector,
    affinity,
    stopTimer: () => clearInterval(timer),
  };
}

/**
 * Run a router in this process until it is closed.
 *
 * @param {{env?: NodeJS.ProcessEnv, port?: number, security?: object, fetchImpl?: typeof fetch, shared?: boolean, signals?: boolean}} options
 * @returns {Promise<{url: string, port: number, token: string, close: () => Promise<void>, until: () => Promise<void>, warnings: string[]}>}
 */
export async function serve({ env = process.env, port, security, fetchImpl, shared = true, signals = shared } = {}) {
  const { config, warnings } = await loadRouterConfig({ env });
  const ledger = createLedger();
  // Every router writes to the one shared file, so `router log` sees what all
  // of them served, the per-session ones included.
  ledger.subscribe((entry) => {
    appendLedgerEntry(entry, { env }).catch(() => {});
  });
  const { deps, selector, affinity, stopTimer } = buildDeps({ env, config, security, fetchImpl, ledger });
  // Conversations a previous router bound keep their accounts, and caches.
  await affinity.load();
  // One snapshot before the first request, so the first launch of the day does
  // not pay for an inventory inside its own latency budget.
  await selector.refresh({ now: Date.now(), force: true }).catch(() => null);

  const wanted = Number.isSafeInteger(port) ? port : shared ? config.port : 0;
  const apply = applyConfig({ config, affinity });
  const control = createControl({ env, config, ledger, selector, security, fetchImpl, apply });
  // The object the server reads on every request: a reloaded route table is
  // put here, so a change of mode applies to the next request.
  const routerDeps = { ...deps, control };
  let server;
  try {
    const token = shared ? await routerToken(env) : undefined;
    server = await startRouter({ env, port: wanted, token, deps: routerDeps });
  } catch (error) {
    stopTimer();
    if (error?.code === "EADDRINUSE") {
      const running = await probe(`http://${HOST}:${wanted}`, { fetchImpl });
      const who = running ? `a zclaude router (pid ${running.pid})` : "something that is not a zclaude router";
      // Never quietly moved. A router on a port nobody was told about looks
      // healthy while answering nothing.
      throw new Error(`port ${wanted} is already held by ${who}.`, { cause: error });
    }
    throw error;
  }
  control.attach({ port: server.port, token: server.token });
  const stopReload = shared ? watchConfig(apply, { env }) : () => {};

  const written = shared
    ? await writeRouterState(
        { pid: process.pid, port: server.port, token: server.token, host: hostname(), startedAt: Date.now() },
        env,
      ).catch((error) => {
        log.warn("router", "router state not written", { error });
        return null;
      })
    : null;

  let closing = null;
  const close = () => {
    closing ??= (async () => {
      stopTimer();
      stopReload();
      await server.close();
      await affinity.save();
      if (written) await rm(written, { force: true }).catch(() => {});
      await invalidateLaunchTable(env);
      log.info("router", "stopped", { port: server.port });
    })();
    return closing;
  };

  /** @type {Array<() => void>} */
  const removers = [];
  if (signals) {
    for (const signal of ["SIGINT", "SIGTERM"]) {
      const onSignal = () => {
        // Exit either way: a close that fails still means this router is
        // stopping, and hanging on to the terminal after Ctrl-C is worse than
        // leaving a socket for the kernel to reclaim.
        const leave = () => process.exit(0);
        close().catch(leave).then(leave).catch(leave);
      };
      process.on(signal, onSignal);
      removers.push(() => process.removeListener(signal, onSignal));
    }
  }

  return {
    url: server.url,
    port: server.port,
    token: server.token,
    warnings,
    close: async () => {
      for (const remove of removers) remove();
      await close();
    },
    // Resolves when the server closes, which is what `router serve` awaits.
    until: () =>
      new Promise((resolve) => {
        if (closing) closing.then(resolve).catch(resolve);
        else server.onClose(resolve);
      }),
  };
}

/**
 * The one way a new table reaches a running router, from the file or the page:
 * into the config object every request reads (mutated in place, so the handler,
 * the control plane and the selector never hold two copies), and the affinity
 * settings into the affinity store.
 */
export function applyConfig({ config, affinity }) {
  return (next) => {
    Object.assign(config, next);
    affinity.configure(next.affinity);
  };
}

/**
 * Re-read the route table when its file changes, so `zclaude router on
 * --balanced`, `router off` or an edit applies to the next request with no
 * restart (a restart cuts every reply being streamed). Checked every two
 * seconds by modification time, which costs one stat.
 * @returns {() => void} stop watching
 */
function watchConfig(apply, { env, everyMs = 2000 }) {
  const path = routerConfigPath(env);
  let seen = null;
  const mtime = () =>
    stat(path)
      .then((info) => info.mtimeMs)
      .catch(() => 0);
  mtime()
    .then((value) => {
      seen = value;
    })
    .catch(() => {});
  const timer = setInterval(async () => {
    const now = await mtime();
    if (seen === null || now === seen) return;
    seen = now;
    const { config } = await loadRouterConfig({ env });
    apply(config);
    log.info("router", "route table reloaded", { anthropic: config.anthropic, enabled: config.enabled });
  }, everyMs);
  timer.unref?.();
  return () => clearInterval(timer);
}
