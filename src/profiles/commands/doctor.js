// `zclaude account check`: what is wrong with the profiles and the shell.
//
// Every profile is read once, and every check is answered from that one read.

import { EXIT } from "../../errors.js";
import { log } from "../../logger.js";
import { info, success, warn } from "../../ui/log.js";
import { overridingAuthVars } from "../../claude.js";
import { MANAGED_SETTINGS_PATHS } from "../../claude-settings.js";
import { sameAccountGroups } from "../../credentials/identity.js";
import { accountState, describeBinding } from "../binding.js";
import { prepareLaunch } from "../launch.js";
import { CLAUDE_COMMANDS } from "../paths.js";
import { isLocalServer, listRegistered } from "../registry.js";
import { detachedShares } from "../share.js";
import { stat } from "node:fs/promises";
import { probeRows } from "./list.js";
import { checkLocal } from "./local.js";

async function missing(path) {
  return !(await stat(path)
    .then(() => true)
    .catch(() => false));
}

/**
 * What is wrong with one profile, from the probe the listing already made of
 * it: nothing here reads the profile again.
 * @param {{record: object, probe: object}} row
 */
async function checkProfile({ record, probe }) {
  if (isLocalServer(record)) return checkLocal(record);
  /** @type {{what: string, fix?: string}[]} */
  const problems = [];
  if (await missing(record.dir)) {
    problems.push({
      what: `${record.dir} is gone`,
      fix: `Recreate it with \`zclaude account add ${record.name}\` after \`zclaude account remove ${record.name}\`. An empty directory at the same path would reuse the old credential.`,
    });
    return problems;
  }
  const detached = await detachedShares({ configDir: record.dir, share: record.share });
  if (detached.length > 0) {
    problems.push({
      what: `${record.name}: ${detached.join(", ")} stopped being shared (a write replaced the link)`,
      fix: "Run `zclaude account check --fix` to relink after moving the local copy aside.",
    });
  }
  if (CLAUDE_COMMANDS.includes(record.name)) {
    problems.push({
      what: `${record.name}: shares a name with a claude command, so \`zclaude ${record.name}\` starts the profile`,
      fix: `Use \`zclaude -- ${record.name}\` to reach claude's own command, or rename the profile.`,
    });
  }
  if (probe.credential === "file")
    problems.push({ what: `${record.name}: credentials are in a plaintext file, not the Keychain` });
  else if (probe.credential === "unknown")
    problems.push({ what: `${record.name}: the Keychain could not be read (locked, or running over SSH)` });
  if (record.provider === "zai" && !probe.key)
    problems.push({ what: `${record.name}: no Z.ai key stored`, fix: `Run \`zclaude account login ${record.name}\`.` });
  return problems;
}

async function environmentChecks(env) {
  const pinned = typeof env.CLAUDE_CONFIG_DIR === "string" && env.CLAUDE_CONFIG_DIR.trim();
  const inherited = overridingAuthVars(env);
  const managed = await Promise.all(
    managedSettingsPaths().map(async (path) =>
      (await missing(path))
        ? null
        : {
            what: `Managed settings are in force (${path})`,
            fix: "These are machine-wide policy and apply to every profile, including personal ones. No profile can opt out.",
          },
    ),
  );
  return [
    pinned
      ? {
          what: `This shell exports CLAUDE_CONFIG_DIR=${env.CLAUDE_CONFIG_DIR}`,
          fix: "Your default Claude Code login is unreachable from here. Unset it, or use `zclaude account shell` instead of a pinned shell.",
        }
      : null,
    inherited.length > 0
      ? {
          what: `${inherited.join(", ")} is set in this shell`,
          fix: "Those override an account login for every profile. Unset them unless you meant to use an API key.",
        }
      : null,
    ...managed,
  ].filter(Boolean);
}

/**
 * Two profiles signed in to one account. Legitimate for a moment (the same
 * login registered twice), but they share a quota, so rotation between them
 * moves nothing and their usage rows match to the percentage point. It is
 * nearly always a sign-in that picked the wrong organisation: one address can
 * hold a company seat and a personal subscription, and the consent screen
 * offers both.
 */
function checkSharedAccounts(rows) {
  return sameAccountGroups(rows.map(({ record, probe }) => ({ name: record.name, ...probe.identity }))).map(
    (names) => ({
      what: `${names.join(" and ")} are signed in to the same account, so they share one quota and report the same usage`,
      fix: `One address can hold two accounts in two organisations. \`zclaude account login ${names.at(-1)}\` and pick the other organisation, or remove the profile you do not need.`,
    }),
  );
}

/**
 * A profile signed in to an account it is not for.
 *
 * It cannot happen through `zclaude account login` any more, which undoes such
 * a sign-in. It can still happen from outside: `/logout` inside a session, or
 * a plain `claude` run with that config directory. Everything zclaude says
 * about the profile afterwards (its usage, its plan size, whether rotation
 * should send work to it) describes the wrong account.
 */
function checkDrift(rows) {
  const problems = [];
  for (const { record, probe } of rows) {
    if (record.provider !== "anthropic" || !record.account) continue;
    const { state, bound, found } = accountState(record, probe.identity);
    if (state !== "drifted") continue;
    problems.push({
      what: `${record.name} is for ${describeBinding(bound)} but is signed in as ${describeBinding(found)}`,
      fix: `\`zclaude account login ${record.name}\` to sign back in as the right one; another account gets a profile of its own (\`zclaude account add <name>\`).`,
    });
  }
  return problems;
}

export async function cmdDoctor({ env, options }) {
  const records = await listRegistered(env);
  // Every profile is read once (its login and its identity), and every check
  // below is answered from that one read.
  const rows = await probeRows(records);
  /** @type {{what: string, fix?: string}[]} */
  const found = [...(await environmentChecks(env)), ...checkSharedAccounts(rows), ...checkDrift(rows)];
  for (const row of rows) found.push(...(await checkProfile(row)));

  if (options.fix) {
    for (const record of records) {
      // A model server has no config directory to relink.
      if (isLocalServer(record)) continue;
      const prepared = await prepareLaunch(record, env);
      if (prepared.occupied.length > 0)
        warn(`${record.name}: ${prepared.occupied.join(", ")} hold local copies, so they were left alone.`);
    }
    info("Relinked what could be relinked.");
  }
  if (found.length === 0) {
    success(`Checked ${records.length} profile${records.length === 1 ? "" : "s"}. Nothing looks wrong.`);
    return EXIT.OK;
  }
  for (const problem of found) {
    warn(problem.what);
    if (problem.fix) info(`  ${problem.fix}`);
  }
  log.info("profile", "doctor", { problems: found.map((problem) => problem.what) });
  return EXIT.OK;
}

/** Machine-wide policy files for this platform. */
function managedSettingsPaths(platform = process.platform) {
  return MANAGED_SETTINGS_PATHS[platform] ?? [];
}
