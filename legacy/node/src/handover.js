// Moving an editor session to a new account without reloading anything.
//
// A Claude Code panel runs one claude process per session, started through
// zclaude's wrapper, so a process keeps the account it started on. Claude
// Code's own way of moving a session (after a sign-in, say) is to end the
// process at the next turn boundary: the panel closes the channel without an
// error, and the next message starts a fresh process that resumes the session.
// This does the same from outside. The wrapper relays claude's stdin and stdout
// instead of handing them over, reads only the type at the start of each line
// (a "user" line starts a turn, a "result" line ends one), and when the account
// this session should be on changes, it waits for a turn boundary and a quiet
// moment, then closes claude's stdin. claude ends cleanly, the panel's next
// message comes back through the wrapper, and the wrapper starts it on the new
// account with the same transcript.
//
// Nothing here reads a message's content. A line that does not start the way
// Claude Code's stream does is passed through and counts for nothing.

import { log } from "./logger.js";

const TYPE_AT_START = /^\{\s*"type"\s*:\s*"([a-z_]+)"/u;

/**
 * Split a byte stream into lines and report each line's leading type. Lines
 * can be megabytes (a pasted file), so only the head is matched, and a partial
 * line is held only until its newline arrives.
 * @param {(type: string) => void} onType
 */
export function lineTypes(onType) {
  let head = "";
  let atLineStart = true;
  return (/** @type {Buffer | string} */ chunk) => {
    const text = typeof chunk === "string" ? chunk : chunk.toString("utf8");
    let start = 0;
    for (let index = text.indexOf("\n"); index !== -1; index = text.indexOf("\n", start)) {
      if (atLineStart || head) {
        const line = head + text.slice(start, Math.min(index, start + 64));
        const match = TYPE_AT_START.exec(line);
        if (match) onType(match[1]);
      }
      head = "";
      atLineStart = true;
      start = index + 1;
    }
    if (start >= text.length || head.length >= 64) return;
    head += text.slice(start, start + 64 - head.length);
    atLineStart = false;
  };
}

/**
 * The relay between the editor and claude, with the hand-over.
 *
 * `wanted` answers, when asked, whether this session should now be on another
 * account; it is asked every `pollMs` and must be cheap. `quietMs` is how long
 * claude must have said nothing after its last result: a background task
 * reports on stdout, so a session whose turn ended but whose tasks still talk
 * is left alone. `graceMs` is how long claude gets to end after its stdin
 * closes before it is sent SIGTERM.
 *
 * @param {import("node:child_process").ChildProcess} child spawned with stdin and stdout piped
 * @param {{wanted: () => Promise<boolean>, input?: import("node:stream").Readable, output?: NodeJS.WritableStream, pollMs?: number, quietMs?: number, graceMs?: number, now?: () => number}} options
 */
export function relay(
  child,
  {
    wanted,
    input = process.stdin,
    output = process.stdout,
    pollMs = 2000,
    quietMs = 3000,
    graceMs = 10_000,
    now = Date.now,
  },
) {
  const state = { busy: false, lastOutput: now(), handing: false, checking: false };
  const { stdin, stdout } =
    /** @type {{stdin: import("node:stream").Writable, stdout: import("node:stream").Readable}} */ (
      /** @type {unknown} */ (child)
    );

  const inbound = lineTypes((type) => {
    if (type === "user") state.busy = true;
  });
  const outbound = lineTypes((type) => {
    if (type === "result") state.busy = false;
  });

  input.on("data", (chunk) => {
    if (state.handing) {
      // The panel wrote after the hand-over began. claude's stdin is closed, so
      // this cannot reach it; the panel sees the session end with no answer
      // and offers the prompt again, now on the new account.
      log.warn("handover", "input arrived after the hand-over began; the panel resends it");
      return;
    }
    inbound(chunk);
    if (!stdin.write(chunk)) input.pause();
  });
  stdin.on("drain", () => input.resume());
  stdin.on("error", (error) => log.debug("handover", "claude's stdin closed", { error }));
  input.on("end", () => stdin.end());

  stdout.on("data", (chunk) => {
    state.lastOutput = now();
    outbound(chunk);
    if (!output.write(chunk)) stdout.pause();
  });
  output.on("drain", () => stdout.resume());

  let killer = null;
  const timer = setInterval(async () => {
    if (state.handing || state.checking || state.busy || now() - state.lastOutput < quietMs) return;
    state.checking = true;
    try {
      if (!(await wanted()) || state.busy || state.handing) return;
      state.handing = true;
      log.info("handover", "session idle on the wrong account; ending it at the turn boundary", { pid: child.pid });
      stdin.end();
      killer = setTimeout(() => child.kill("SIGTERM"), graceMs);
      killer.unref?.();
    } catch (error) {
      log.debug("handover", "could not tell which account the session wants", { error });
    } finally {
      state.checking = false;
    }
  }, pollMs);
  timer.unref?.();

  child.once("exit", () => {
    clearInterval(timer);
    if (killer) clearTimeout(killer);
    // The panel's end of the pipe would otherwise hold this process open after
    // claude has gone.
    input.destroy?.();
  });
  return state;
}
