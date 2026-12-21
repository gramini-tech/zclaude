// `zclaude sessions`: what is running, on which account, and whether it is
// doing anything.
//
// The point is not bookkeeping. Two terminals on one account share its
// five-hour window, so before starting a third it is worth knowing that two are
// already there and one of them has been asleep since lunch.

import { EXIT } from "./errors.js";
import { allSessions, byAccount, byProfile } from "./sessions/index.js";
import { elapsed } from "./usage/when.js";
import { info } from "./ui/log.js";
import { printView, style } from "./ui/panel.js";

const STATE_TEXT = Object.freeze({
  working: "active",
  idle: "idle",
  // Started outside zclaude: running, but its activity is not tracked.
  unknown: "outside",
});

/**
 * @param {{options: object, env: NodeJS.ProcessEnv}} context
 * @param {{now?: number, psImpl?: (args: string[]) => Promise<string>, dirOf?: (pid: number, known: string[]) => Promise<string | null>}} [deps]
 */
export async function cmdSessions({ options, env }, { now = Date.now(), psImpl, dirOf } = {}) {
  const sessions = await allSessions({ env, now, psImpl, dirOf });
  if (options.json) {
    process.stdout.write(
      `${JSON.stringify({ sessions, byProfile: [...byProfile(sessions)], byAccount: [...byAccount(sessions)] }, null, 2)}\n`,
    );
    return EXIT.OK;
  }
  if (sessions.length === 0) {
    info("Nothing is running.");
    info("Sessions started by zclaude are tracked here; this machine only.");
    return EXIT.OK;
  }
  const grey = (text) => style(text, "grey");
  const width = Math.max(...sessions.map((session) => (session.profile ?? "unknown").length), 7);
  const lines = sessions.map((session) => {
    const dot = { working: style("●", "green"), idle: grey("○") }[session.state] ?? grey("·");
    const name = (session.profile ?? "unknown").padEnd(width);
    const state = (STATE_TEXT[session.state] ?? session.state).padEnd(8);
    const last = session.tracked ? elapsed(session.lastActiveAt || session.startedAt, now).padEnd(9) : " ".repeat(9);
    // A routed session is not spending the account its profile names, so the
    // profile column alone would mislead anybody reading this to decide where
    // to start the next one.
    const via = session.routed ? "routed  " : " ".repeat(8);
    return `${dot} ${name}  ${state} ${grey(last)} ${grey(via)}${grey(session.cwd ?? `pid ${session.pid}`)}`;
  });
  process.stdout.write(`${lines.join("\n")}\n`);
  const crowded = [...byProfile(sessions)].filter(([, entry]) => entry.total > 1);
  printView({
    notes: crowded.map(([profile, entry]) => `${profile} runs ${entry.total} sessions on one account's limits`),
    hint: sessions.some((session) => session.routed)
      ? "A routed session's name is where it started; `zclaude router log` shows where each request went."
      : null,
  });
  return EXIT.OK;
}
