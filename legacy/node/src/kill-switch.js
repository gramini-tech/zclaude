// The kill switch: `zclaude off` puts every claude on the machine back on
// Claude Code's own default login, as if zclaude were not installed, and
// `zclaude on` puts back what it took away.
//
// Off is a marker file first (config.js offMarkerPath), which every shim and
// `zclaude exec` honour before doing anything else, so the switch holds even
// for a shim this run cannot remove and for a zclaude that cannot run at all
// (create the file by hand). Then the overrides go: routing is turned off (the
// router serves the sessions still pointed at it and stops by itself, so no
// open session is cut), and the shims, their PATH line and the editors' process
// wrapper setting are removed. Open editor sessions move to the default login
// at their next turn boundary; an open terminal session keeps running as it
// started.
//
// What it leaves: profiles and their logins, the renewal job and the sync
// service. None of them changes which login a claude starts on.

import { existsSync } from "node:fs";
import { readFile, rm } from "node:fs/promises";

import { offMarkerPath } from "./config.js";
import { EXIT } from "./errors.js";
import { installShims, shimStatus, uninstallShims } from "./global.js";
import { invalidateLaunchTable } from "./launch-table.js";
import { log } from "./logger.js";
import { loadRouterConfig, writeRouterConfig } from "./router/config.js";
import { writeJsonAtomic } from "./store.js";
import { info, success } from "./ui/log.js";

/** Whether the kill switch is on. One stat: `zclaude exec` asks before every launch. */
export function isOff(env = process.env) {
  return existsSync(offMarkerPath(env));
}

/**
 * What `zclaude off` turned off, for `zclaude on`; null when zclaude is not
 * off, and an empty record for a marker made by hand (nothing to put back).
 * @returns {Promise<{at?: string, routing?: boolean, anthropic?: string, shims?: boolean} | null>}
 */
export async function offRecord(env = process.env) {
  if (!isOff(env)) return null;
  try {
    const stored = JSON.parse(await readFile(offMarkerPath(env), "utf8"));
    return stored && typeof stored === "object" ? stored : {};
  } catch {
    return {};
  }
}

function printJson(value) {
  process.stdout.write(`${JSON.stringify(value, null, 2)}\n`);
  return EXIT.OK;
}

/**
 * `zclaude off`. Idempotent: a second run keeps the first run's record (what
 * to put back) and removes whatever override has reappeared since.
 * @param {{env: NodeJS.ProcessEnv, options: {json?: boolean}, platform?: NodeJS.Platform}} context
 */
export async function cmdOff({ env, options, platform = process.platform }) {
  const { config } = await loadRouterConfig({ env });
  const record = (await offRecord(env)) ?? {
    at: new Date().toISOString(),
    routing: config.enabled === true,
    anthropic: config.anthropic,
    shims: shimStatus({ env, platform }).installed,
  };
  // The marker before anything else: from this write on, a shim still on disk
  // passes through, whatever happens to the steps after it.
  await writeJsonAtomic(offMarkerPath(env), record);
  if (config.enabled) await writeRouterConfig({ ...config, enabled: false }, { env });
  const removed = await uninstallShims({ env, platform });
  await invalidateLaunchTable(env);
  log.info("cli", "zclaude is off", { record, rc: removed.rc });
  if (options.json) return printJson({ off: true, ...record });
  success("zclaude is off. Every new claude, in a terminal or an editor, starts on your default login.");
  if (record.routing) info("  Routing is off; the router finishes the sessions still on it and then stops.");
  for (const path of removed.rc) info(`  Took the PATH line out of ${path}.`);
  info("  Open editor sessions move to the default login at their next turn boundary.");
  info("  `zclaude on` puts back what this turned off.");
  return EXIT.OK;
}

/**
 * `zclaude on`: put back what `zclaude off` turned off, then remove the marker.
 * Routing comes back only if it was on, in the mode it was in; the person
 * accepted its risk when they turned it on.
 * @param {{env: NodeJS.ProcessEnv, options: object, platform?: NodeJS.Platform}} context
 * @param {{routerOn: (context: object) => Promise<number>}} deps
 */
export async function cmdOn(context, { routerOn }) {
  const { env, options, platform = process.platform } = context;
  const record = await offRecord(env);
  if (!record) {
    if (options.json) return printJson({ off: false });
    info("zclaude is not off.");
    return EXIT.OK;
  }
  if (record.shims) await installShims({ env, platform });
  await rm(offMarkerPath(env), { force: true });
  await invalidateLaunchTable(env);
  if (record.routing) {
    const balanced = record.anthropic === "balanced";
    await routerOn({ ...context, options: { ...options, json: false, yes: true, balanced, args: ["on"] } });
  }
  log.info("cli", "zclaude is on", { record });
  if (options.json) return printJson({ off: false, restored: record });
  success(
    `zclaude is on again${record.shims ? ": claude follows `zclaude use`" : ""}${record.routing ? ", routed" : ""}.`,
  );
  if (record.shims) info("  Open a new terminal to pick up the PATH line.");
  return EXIT.OK;
}
