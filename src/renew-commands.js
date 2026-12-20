// The renewal job that keeps profile logins alive: `zclaude setup renewal`
// installs it (`--remove` takes it out), `zclaude setup` shows it, and the
// schedule runs `zclaude self renew`.

import { EXIT, usageError } from "./errors.js";
import { zclaudeHome } from "./config.js";
import { serviceCommand } from "./daemon.js";
import { listRegistered } from "./profiles/registry.js";
import { describeResult, runRenewal } from "./renew/job.js";
import { INTERVAL_SECONDS, RENEW_ARGS, install, status, uninstall } from "./renew/schedule.js";
import { readRenewState } from "./renew/state.js";
import { info, paint, success, warn } from "./ui/log.js";
import { join } from "node:path";

const grey = (text) => paint(text, "grey", process.stdout);

/** The command the schedule runs: this installation, by Node named in full. */
export const renewCommand = (env = process.env) => serviceCommand({ args: RENEW_ARGS, env });

/**
 * What is wrong with a schedule that is in place: a command this installation
 * would not write (an older zclaude's, or one that leans on PATH), or a job
 * that has not run for two of its intervals. Each is a sentence for a warning;
 * none means it is healthy.
 * @param {{installed: boolean, command?: string[] | null, since?: string | null}} schedule
 * @param {{lastRun: string | null}} state
 */
export function scheduleProblems(schedule, state, { env = process.env, now = Date.now() } = {}) {
  if (!schedule.installed) return [];
  const problems = [];
  const expected = renewCommand(env);
  if (schedule.command && schedule.command.join(" ") !== expected.join(" "))
    problems.push(
      `The schedule runs \`${schedule.command.join(" ")}\`, not this installation's command. \`zclaude setup renewal\` rewrites it.`,
    );
  // A job that has never run is timed from when it was scheduled, so a fresh schedule is not a problem yet.
  const reference = state.lastRun ?? schedule.since ?? null;
  const last = reference ? Date.parse(reference) : NaN;
  if (Number.isFinite(last) && now - last > 2 * INTERVAL_SECONDS * 1000)
    problems.push(
      `The renewal has not run since ${state.lastRun ?? `it was scheduled (${reference})`}. Its log: ${join(zclaudeHome(env), "logs", "renew.log")}.`,
    );
  return problems;
}

/**
 * @param {{options: object, env: NodeJS.ProcessEnv, security?: object, fetchImpl?: typeof fetch}} context
 */
export async function renewNow({ options, env, security, fetchImpl }) {
  const { results, stopped, rotates } = await runRenewal({ env, security, fetchImpl, force: Boolean(options.force) });
  if (options.json) {
    process.stdout.write(`${JSON.stringify({ results, stopped, rotates }, null, 2)}\n`);
    return EXIT.OK;
  }
  if (results.length === 0) {
    info("No Anthropic profiles to keep alive.");
    return EXIT.OK;
  }
  const width = Math.max(...results.map((entry) => entry.profile.length));
  for (const entry of results) process.stdout.write(`${entry.profile.padEnd(width)}  ${describeResult(entry)}\n`);
  if (stopped) warn(`Stopped early: ${stopped}`);
  return EXIT.OK;
}

export async function installRenewal({ env, options, platform }) {
  const profiles = (await listRegistered(env)).filter((profile) => profile.provider === "anthropic");
  if (profiles.length === 0 && !options.force) {
    info("There are no Anthropic profiles to keep alive yet, so nothing was scheduled.");
    info("Run this again after `zclaude account add`, or pass --force to schedule it anyway.");
    return EXIT.OK;
  }
  const result = await install({ command: renewCommand(env), env, platform, logDir: join(zclaudeHome(env), "logs") });
  if (result.installed) {
    success(`Scheduled with ${result.mechanism}${result.path ? ` (${result.path})` : ""}.`);
    info(`It runs every ${INTERVAL_SECONDS / 3600} hours and refreshes only what is about to expire.`);
    return EXIT.OK;
  }
  if (result.mechanism === "schtasks") {
    info("On Windows, schedule it yourself with:");
    process.stdout.write(`${result.command}\n`);
    return EXIT.OK;
  }
  throw usageError(`Could not schedule the renewal with ${result.mechanism}.`, result.detail);
}

/** After an install or update: rewrite a schedule that is in place but runs another command. */
export async function refreshRenewal({ env = process.env, platform = process.platform } = {}) {
  const schedule = await status({ env, platform });
  if (!schedule.installed) return { state: "absent" };
  const want = renewCommand(env);
  if (schedule.command && schedule.command.join(" ") === want.join(" ")) return { state: "current" };
  const result = await install({ command: want, env, platform, logDir: join(zclaudeHome(env), "logs") });
  return { state: result.installed ? "rewritten" : "failed", detail: result.detail ?? null };
}

export async function removeRenewal({ env, platform }) {
  const result = await uninstall({ env, platform });
  if (result.removed.length === 0) info("Nothing was scheduled.");
  else success(`Removed: ${result.removed.join(", ")}.`);
  return EXIT.OK;
}

export async function renewalStatus({ env, options, platform }) {
  const [schedule, state] = await Promise.all([status({ env, platform }), readRenewState(env)]);
  if (options.json) {
    const problems = scheduleProblems(schedule, state, { env });
    process.stdout.write(`${JSON.stringify({ schedule, ...state, problems }, null, 2)}\n`);
    return EXIT.OK;
  }
  // Wide enough for the longest profile name, so `hoomanely-alt` never runs into its state.
  const names = [...Object.keys(state.results ?? {}), ...Object.keys(state.quarantined ?? {})];
  const width = Math.max(12, ...names.map((name) => name.length + 2));
  const label = (text) => grey(text.padEnd(width));
  const lines = [
    `${label("schedule")}${schedule.installed ? `${schedule.mechanism}${schedule.loaded === false ? " (written, not loaded)" : ""}` : "not scheduled"}`,
    schedule.path ? `${label("")}${schedule.path}` : null,
    `${label("last run")}${state.lastRun ?? "never"}`,
  ];
  const lastResults = Object.entries(state.results ?? {});
  for (const [name, entry] of lastResults) {
    lines.push(`${label(name)}${entry.state} ${grey(entry.at ?? "")}`.trimEnd());
  }
  const quarantined = Object.entries(state.quarantined ?? {});
  for (const [name, entry] of quarantined) {
    lines.push(`${label(name)}needs signing in again ${grey(`since ${entry.at}`)}`);
  }
  if (state.rotates !== null) {
    lines.push(
      `${label("rotation")}${state.rotates ? "your account rotates refresh tokens, so renewing keeps the lineage alive" : "your account keeps the same refresh token across renewals"}`,
    );
  }
  process.stdout.write(`${lines.filter(Boolean).join("\n")}\n`);
  const problems = scheduleProblems(schedule, state, { env });
  for (const problem of problems) warn(problem);
  return EXIT.OK;
}
