// Gathering the launch table's answers (launch-table.js) and writing it.
//
// Runs on the Node path only (`zclaude exec`, after claude has started, so it
// never delays the launch that took that path). It reads what a launch would:
// the active account and the pins, the profiles with the --settings file each
// is started with (prepareLaunch, which also brings its shared settings up to
// date), the router when routing is on, and the passthrough lines of the
// user's own settings file.

import { stat } from "node:fs/promises";

import { accountsPath, readAccounts } from "./active.js";
import { findClaude } from "./claude.js";
import { pick } from "./accounts/rank.js";
import { inventory } from "./accounts/inventory.js";
import { log } from "./logger.js";
import { prepareLaunch } from "./profiles/launch.js";
import { listRegistered, registryPath } from "./profiles/registry.js";
import { loadRouterConfig, routerConfigPath } from "./router/config.js";
import { ownCustomHeaders, routingInject } from "./router/inject.js";
import { readRouterState, routerStatePath, routerToken, routerUrl } from "./router/state.js";
import { extraEnv, loadLayeredConfig } from "./settings.js";
import { pathWithoutShims } from "./global.js";
import { invalidateLaunchTable, launchTableStale, writeLaunchTable } from "./launch-table.js";

/** A pid no process has, for "routing is on but the router is not running": the shim's liveness check fails on it. */
const NO_ROUTER = 2_147_483_647;

/** The router's answers for the table, or null with routing off. */
async function routerFacts(env) {
  const { config } = await loadRouterConfig({ env });
  if (!config.enabled) return null;
  const [state, token] = await Promise.all([readRouterState(env), routerToken(env)]);
  if (!state) return { url: "", port: "", token: "", pid: NO_ROUTER };
  const url = routerUrl(state);
  return { url, port: String(new URL(url).port), token, pid: Number(state.pid) || NO_ROUTER };
}

/** The files the table is built from, by when each last changed (0 when absent). */
function inputStamps(env) {
  const paths = [accountsPath(env), registryPath(env), routerConfigPath(env), routerStatePath(env)];
  const mtime = (path) =>
    stat(path)
      .then((one) => one.mtimeMs)
      .catch(() => 0);
  return Promise.all(paths.map(mtime));
}

/**
 * Write the table again when it needs it (launchTableStale), and only then:
 * `zclaude exec` calls this after every start that took the Node path, editor
 * sessions included, and most of those find the table current.
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, now?: number}} [options]
 */
export async function refreshLaunchTable(options = {}) {
  if (!(await launchTableStale(options))) return false;
  return rebuildLaunchTable(options);
}

/**
 * Build the table from this machine's state and write it. Every read is
 * independent of the others, so they run together, the profiles' preparation
 * included. A state change that lands while this runs would make the table
 * stale the moment it is written, so the inputs are compared before and after
 * and the table is dropped when one moved.
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, now?: number}} [options]
 */
async function rebuildLaunchTable({ env = process.env, platform = process.platform, now = Date.now() } = {}) {
  const claude = findClaude({ env: { ...env, PATH: pathWithoutShims(env.PATH, env) } });
  if (!claude) return null;
  const before = await inputStamps(env);
  const [accounts, router, registered, layered] = await Promise.all([
    readAccounts(env),
    routerFacts(env),
    listRegistered(env),
    loadLayeredConfig({ env }),
  ]);
  const own = router?.url ? await ownCustomHeaders(env) : [];
  const records = registered.filter((record) => record.provider === "anthropic" && record.dir);
  const wantsAuto = accounts.active === "auto" || Object.values(accounts.pins).includes("auto");
  const [profiles, chosen] = await Promise.all([
    Promise.all(
      records.map(async (record) => {
        const inject = router?.url
          ? routingInject({ url: router.url, token: router.token, profile: record.name, own })
          : null;
        const prepared = await prepareLaunch(record, env, { inject });
        const at = prepared.claudeArgs.indexOf("--settings");
        return { name: record.name, dir: prepared.configDir, settings: at === -1 ? null : prepared.claudeArgs[at + 1] };
      }),
    ),
    wantsAuto ? inventory({ env, now }).then(({ accounts: all }) => pick(all ?? [], "opus", { now })) : null,
  ]);
  const pins = Object.entries(accounts.pins).map(([dir, account]) => ({ dir, account }));
  await writeLaunchTable(
    {
      claude,
      active: accounts.active,
      autoPick: chosen?.target ? { name: chosen.target, at: now } : null,
      pins,
      profiles,
      router,
      extra: /** @type {Record<string, string>} */ (extraEnv({ user: layered.user })),
    },
    { env, platform },
  );
  const after = await inputStamps(env);
  if (after.some((stamp, index) => stamp !== before[index])) {
    await invalidateLaunchTable(env);
    log.info("launch", "launch table dropped: its inputs changed while it was built");
    return false;
  }
  log.info("launch", "launch table written", { profiles: profiles.length, pins: pins.length, routed: Boolean(router) });
  return true;
}
