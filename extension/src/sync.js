// Sync from the editor: set up, sign another machine in, run a round, stop. The two
// flows that need a terminal-style channel run the binary (cli.js `converse`); the rest
// are calls.

"use strict";

const vscode = require("vscode");
const { converse } = require("./cli.js");
const { change, readSync } = require("./calls.js");
const { refreshAll, report } = require("./bar.js");
const { locate, reportMissing } = require("./terminal.js");
const { state, log, tell } = require("./host.js");

/** "123456" as "123 456", as both screens show it. */
const spaced = (code) => `${String(code).slice(0, 3)} ${String(code).slice(3)}`;

/**
 * A new recovery passphrase, in VS Code's own masked input box, typed twice.
 * Undefined when the person backs out.
 */
async function askNewPassphrase({ min }) {
  for (;;) {
    const first = await vscode.window.showInputBox({
      title: "Set up sync: choose a recovery passphrase",
      prompt: `At least ${min} characters. Other machines join when one that syncs approves them; this opens the vault when none can. It is never stored or sent, and nobody can reset it: keep it in your password manager.`,
      password: true,
      ignoreFocusOut: true,
      validateInput: (value) => (value.length >= min ? null : `At least ${min} characters (${value.length} so far).`),
    });
    if (first === undefined) return first;
    const again = await vscode.window.showInputBox({
      title: "Set up sync: the same passphrase again",
      password: true,
      ignoreFocusOut: true,
      validateInput: (value) => (value !== first && value.length >= first.length ? "Not the same passphrase." : null),
    });
    if (again === undefined) return again;
    if (again === first) return first;
  }
}

/** The recovery passphrase, to join without waiting for an approval. */
function askRecoveryPassphrase(problem = null) {
  return vscode.window.showInputBox({
    title: "Join with the recovery passphrase",
    prompt: problem ?? "The passphrase set on your first machine.",
    password: true,
    ignoreFocusOut: true,
  });
}

/**
 * Set up sync from the editor, with no terminal: zclaude runs as
 * `sync on --editor` and says each step as a JSON line on stdout, taking the
 * passphrase on its stdin (the sync lane's editor channel). The Google page
 * opens in the browser, the recovery passphrase is asked in VS Code's own
 * masked input box and handed to zclaude on its stdin, and a machine that
 * joins shows the code to approve, with the passphrase as the other way in.
 * Nothing says it is done before the vault is open.
 */
async function syncOn() {
  if (!locate()) {
    await reportMissing();
    return;
  }
  log("sync: setting up from the editor");
  /** @type {{how?: string, email?: string | null} | null} */
  let finished = null;
  let outcome = { code: 0, stderr: "" };
  await vscode.window.withProgress(
    { location: vscode.ProgressLocation.Notification, title: "Setting up sync", cancellable: true },
    async (progress, token) => {
      progress.report({ message: "starting…" });
      const steps = {
        open: async (event) => {
          progress.report({ message: "sign in with Google in your browser…" });
          await vscode.env.openExternal(vscode.Uri.parse(event.url));
        },
        "signed-in": (event) =>
          progress.report({ message: `signed in as ${event.email ?? "you"}; opening your vault…` }),
        passphrase: async (event) => {
          if (event.kind === "recovery") {
            const again = await askRecoveryPassphrase(`${event.error}. ${event.left} tries left.`);
            if (again !== undefined) talk.send(again);
            return;
          }
          progress.report({ message: "one step left: your recovery passphrase" });
          const chosen = await askNewPassphrase(event);
          if (chosen === undefined) talk.stop();
          else talk.send(chosen);
        },
        join: async (event) => {
          progress.report({ message: `waiting for approval · code ${spaced(event.code)}` });
          const choice = await vscode.window.showInformationMessage(
            `"${event.label}" asks to join your synced profiles. Approve it on a machine that already syncs; that screen shows ${spaced(event.code)}.`,
            ...(event.passphrase ? ["Use recovery passphrase"] : []),
          );
          if (choice !== "Use recovery passphrase") return;
          const given = await askRecoveryPassphrase();
          if (given !== undefined) talk.send(given);
        },
        done: (event) => {
          finished = event;
        },
      };
      const talk = converse(state.binary, ["sync", "on", "--editor"], {
        onEvent: (event) => {
          const step = steps[event.event];
          if (step) Promise.resolve(step(event)).catch((error) => log(`sync: ${error.message}`));
        },
      });
      token.onCancellationRequested(() => talk.stop());
      outcome = await talk.ended;
    },
  );
  if (outcome.stderr) log(outcome.stderr);
  await refreshAll();
  if (finished) {
    const how =
      {
        created: "your vault is created",
        approved: "this machine was approved",
        recovered: "the passphrase opened the vault",
        kept: "this machine already had the key",
      }[finished.how] ?? "done";
    tell(
      `Sync is on${finished.email ? ` as ${finished.email}` : ""}: ${how}. Other machines join from their own zclaude.`,
    );
  } else if (outcome.code !== 0) {
    const reason =
      outcome.stderr
        .trim()
        .split("\n")
        .findLast((line) => line.trim()) ?? `exit ${outcome.code}`;
    tell(`Sync was not set up: ${reason.replace(/^[✗!·]\s*/u, "")}`, "error");
  }
}

/**
 * Which machine to sign in, when more than one syncs.
 * @param {Array<{machine: string, label: string}>} machines
 */
async function pickMachine(machines) {
  const rows = machines.map((one) => ({ label: `$(device-desktop) ${one.label}`, machine: one }));
  /** @type {{label: string, machine: {machine: string, label: string}} | undefined} */
  const chosen = /** @type {any} */ (
    await vscode.window.showQuickPick(rows, {
      title: "Sign in another machine",
      placeHolder: "Which machine gets your Claude accounts?",
    })
  );
  return chosen?.machine ?? null;
}

/**
 * Sign another machine's Claude accounts in from here
 * (`zclaude sync login <machine> --editor`): one page opens listing each
 * account with its own link, to paste into the browser profile where that
 * account is signed in, and each login reaches that machine sealed to it. Each
 * step is a JSON line on stdout (the sync lane's editor channel). Progress is
 * one notification; the page's address is also written to the zclaude output.
 */
async function syncLogin() {
  if (!locate()) {
    await reportMissing();
    return;
  }
  const sync = await readSync().catch((error) => {
    report(error);
    return null;
  });
  const machines = sync?.machines ?? [];
  if (machines.length === 0) {
    tell("No other machine syncs yet. Turn sync on there first, then sign it in from here.");
    return;
  }
  const picked = machines.length === 1 ? machines[0] : await pickMachine(machines);
  if (!picked) return;
  /** @type {{installed: string[], waiting: string[], failed: Array<{name: string, why: string}>} | null} */
  let summary = null;
  let outcome = { code: 0, stderr: "" };
  await vscode.window.withProgress(
    { location: vscode.ProgressLocation.Notification, title: `Signing in ${picked.label}`, cancellable: true },
    async (progress, token) => {
      const talk = converse(state.binary, ["sync", "login", picked.label, "--editor"], {
        onEvent: (event) => {
          switch (event.event) {
            case "account": {
              progress.report({ message: `${event.index + 1}/${event.total} signed in (${event.name})` });
              break;
            }
            case "wrong": {
              progress.report({ message: `${event.name}: ${event.why}; open its link in the right browser profile` });
              break;
            }
            case "open": {
              log(`sign-in page: ${event.url}`);
              progress.report({ message: "copy each account's link into the browser profile where it is signed in" });
              Promise.resolve(vscode.env.openExternal(vscode.Uri.parse(event.url))).catch(() => {});
              break;
            }
            case "waiting": {
              progress.report({ message: `waiting for ${event.machine} to pick them up…` });
              break;
            }
            case "done": {
              summary = event;
              break;
            }
            default:
          }
        },
      });
      token.onCancellationRequested(() => talk.stop());
      outcome = await talk.ended;
    },
  );
  if (outcome.stderr) log(outcome.stderr);
  if (!summary) {
    const reason =
      outcome.stderr
        .trim()
        .split("\n")
        .findLast((line) => line.trim()) ?? `exit ${outcome.code}`;
    if (outcome.code !== 0) tell(`${picked.label} was not signed in: ${reason.replace(/^[✗!·]\s*/u, "")}`, "error");
    return;
  }
  const parts = [
    summary.installed.length > 0 ? `signed in: ${summary.installed.join(", ")}` : null,
    summary.waiting.length > 0 ? `waiting for it to sync: ${summary.waiting.join(", ")}` : null,
    summary.failed.length > 0
      ? `not signed in: ${summary.failed.map((one) => `${one.name} (${one.why})`).join("; ")}`
      : null,
  ].filter(Boolean);
  tell(`${picked.label}: ${parts.join(" · ") || "nothing to sign in"}.`, summary.failed.length > 0 ? "error" : "info");
}

async function syncNow() {
  if (!(await change("POST", "sync/now", null, "sync"))) return;
  await refreshAll();
  tell("This machine is in step with your other machines.");
}

async function syncOff() {
  const answer = await vscode.window.showWarningMessage(
    "Stop syncing on this machine?",
    {
      modal: true,
      detail:
        "zclaude signs out of Google here and forgets the vault key. Profiles on this machine stay as they are; the vault and your other machines are untouched.",
    },
    "Stop syncing",
  );
  if (answer !== "Stop syncing" || !(await change("POST", "sync/off", null, "turn sync off"))) return;
  await refreshAll();
  tell("Sync is off on this machine.");
}

module.exports = { syncLogin, syncNow, syncOff, syncOn };
