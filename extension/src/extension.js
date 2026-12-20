// A status bar item that shows each account's usage and switches the account
// Claude Code sessions start on, on the whole machine or for one folder.
//
// Everything it knows comes from `zclaude ... --json`, and every choice is made
// by zclaude (`use`, `pin`). How a session started in the editor reaches the
// account zclaude chose is Claude Code's `claudeCode.claudeProcessWrapper`
// user setting, which `zclaude setup shims` writes (its one writer), and
// which Claude Code reads for every session it starts, so nothing here needs
// a reload. No login is ever touched, and nothing names a profile in settings.

"use strict";

const vscode = require("vscode");

const { converse, findBinary, run, runJson, version } = require("./cli.js");
const {
  ACTIONS,
  CLAUDE_CODE_EXTENSION,
  DEFAULT_LOGIN,
  busyByName,
  claudeMissing,
  claudeMissingPanel,
  configDirOf,
  hoverPanel,
  isSupported,
  outdatedText,
  profileForDir,
  profilesOf,
  quickPickItems,
  selection,
  statusBarText,
  withoutConfigDir,
} = require("./items.js");

let item;
/** The second item: the permission mode new sessions start in, which a click cycles. */
let modeItem;
let binary = null;
let found = null;
let output;

const ENV_SETTING = "environmentVariables";
const WRAPPER_SETTING = "claudeProcessWrapper";

function settings() {
  return vscode.workspace.getConfiguration("zclaude");
}

function locate() {
  const next = findBinary({ setting: settings().get("path", "") });
  if (next !== binary) found = null; // a different binary is a different version
  binary = next;
  return binary;
}

/**
 * Which zclaude this is, asked once per binary. An install that predates the
 * contract answers every --json call with nothing, which would otherwise show
 * as an empty list and no reason for it.
 */
async function zclaudeVersion() {
  if (!binary) return null;
  found ??= (await version(binary)) ?? "unknown";
  return found === "unknown" ? null : found;
}

/**
 * Run a zclaude command in a terminal of its own, as the terminal's process:
 * no shell in between and nothing typed into one, so a slow or unusual shell
 * start-up cannot swallow it (typing into a fresh shell is how "Set up sync"
 * once did nothing). It opens in the editor area, where it cannot be missed,
 * and stays open on its output when the command ends.
 * @param {string} title
 * @param {string[]} args
 */
function zclaudeTerminal(title, args) {
  if (!locate()) return null;
  log(`terminal: zclaude ${args.join(" ")}`);
  const location = vscode.TerminalLocation ? { location: vscode.TerminalLocation.Editor } : {};
  const terminal = vscode.window.createTerminal({ name: title, shellPath: binary, shellArgs: args, ...location });
  terminal.show();
  return terminal;
}

/** Offer the update rather than just refusing. */
async function reportTooOld(installed) {
  const choice = await vscode.window.showWarningMessage(outdatedText(installed), "Update zclaude");
  if (choice !== "Update zclaude") return;
  zclaudeTerminal("zclaude: update", ["self", "update"]);
}

/** The default login, then every profile; with usage when asked and allowed. */
async function readEntries({ usage = false, force = false } = {}) {
  if (!binary) return { entries: [], error: "zclaude was not found" };
  const withUsage = usage && settings().get("showUsage", true);
  const { data, error } = await runJson(binary, [
    "api",
    "accounts",
    ...(withUsage ? ["--usage"] : []),
    ...(force ? ["--force"] : []),
  ]);
  return Array.isArray(data) ? { entries: data, error: null } : { entries: [], error };
}

/** `zclaude router status --json`: on or off, the mode, the alternates and the consent text. */
async function readRouter() {
  if (!binary) return null;
  const { data } = await runJson(binary, ["api", "router"]);
  return data && typeof data === "object" ? data : null;
}

/** `zclaude api mode`: the permission mode new sessions start in, what it means, and the next one. */
async function readMode() {
  if (!binary) return null;
  const { data } = await runJson(binary, ["api", "mode"]);
  return data && typeof data === "object" && data.mode ? data : null;
}

const MODE_ICONS = Object.freeze({ claude: "$(gear)", auto: "$(shield)", edits: "$(edit)", bypass: "$(warning)" });

/** Show the mode on its item. */
async function refreshMode() {
  if (!modeItem) return;
  const mode = await readMode().catch(() => null);
  if (!mode) {
    modeItem.hide();
    return;
  }
  modeItem.text = `${MODE_ICONS[mode.mode] ?? ""} ${mode.mode}`.trim();
  modeItem.tooltip = new vscode.MarkdownString(
    [`**Permission mode: ${mode.mode}**`, "", mode.text, "", `Click to switch to **${mode.next}**.`].join("\n"),
  );
  modeItem.show();
}

/**
 * The click: the next mode. Switching into bypass asks first, the way turning
 * the router on does, because it turns every prompt and check off.
 */
async function cycleMode() {
  const mode = await readMode();
  if (!mode) return;
  if (mode.next === "bypass") {
    const answer = await vscode.window.showWarningMessage(
      "Start new sessions with bypass permissions? Nothing asks and nothing is checked, for any model.",
      { modal: true },
      "Switch to bypass",
      "Skip to the next mode",
    );
    if (!answer) return;
    if (answer !== "Switch to bypass") {
      await change(["api", "mode-set", "claude"], "change the permission mode");
      await refreshMode();
      return;
    }
  }
  if (await change(["api", "mode-set", mode.next], "change the permission mode")) await refreshMode();
}

/** What is running, counted by account and by the profile each was started on. */
async function readBusy() {
  if (!binary) return {};
  const { data } = await runJson(binary, ["api", "sessions"]);
  return data && typeof data === "object" ? data : {};
}

/** Which profile Auto would launch, and why. */
async function readPick() {
  if (!binary) return { pick: null, error: "zclaude was not found" };
  const { data, error } = await runJson(binary, ["api", "best"]);
  return { pick: data?.profile ? data : null, error };
}

/** The folder a Claude Code session in this window starts in, or null. */
function folder() {
  const folders = vscode.workspace.workspaceFolders;
  return Array.isArray(folders) && folders.length > 0 ? folders[0].uri.fsPath : null;
}

/** `zclaude use --json`: the active account, the pins and the shims. */
async function readAccounts() {
  if (!binary) return null;
  const { data, error } = await runJson(binary, ["api", "state"]);
  if (error) log(`zclaude use: ${error}`);
  return data && typeof data === "object" ? data : null;
}

/** A hover that may carry theme icons and command links, which a plain one may not. */
function panel(markdown) {
  const text = new vscode.MarkdownString(markdown);
  text.supportThemeIcons = true;
  // The table, the bars and the links are HTML; without this the hover shows
  // the markup instead of rendering it. VS Code sanitises it to a safe subset,
  // which is what the bars are drawn within.
  text.supportHtml = true;
  // Only for the command: links this extension writes into its own hover.
  text.isTrusted = true;
  return text;
}

/**
 * Update the item. It is already on screen by the time this runs, and it stays
 * there whatever happens here: a badge that says something is wrong beats one
 * that is not there.
 */
async function refreshStatusBar({ force = false } = {}) {
  if (!item) return;
  item.show();
  if (!locate()) {
    item.text = "zc $(warning)";
    item.tooltip = new vscode.MarkdownString(
      ["**zclaude** was not found.", "", "Install it, or set `zclaude.path`.", "", "Click for the settings."].join(
        "\n",
      ),
    );
    return;
  }
  try {
    const installed = await zclaudeVersion();
    if (!isSupported(installed)) {
      item.text = statusBarText({ version: installed });
      item.tooltip = panel(hoverPanel({ version: installed }));
      return;
    }
    // All of it is cached by zclaude for a minute, which is why this can run
    // on every window focus without becoming a network call each time.
    const [{ entries, error }, sessions, read, router, sync] = await Promise.all([
      readEntries({ usage: true, force }),
      readBusy(),
      readAccounts(),
      readRouter(),
      readSync(),
    ]);
    if (error) log(`zclaude account list: ${error}`);
    // zclaude refuses everything without Claude Code (exit 3): say so plainly.
    if (claudeMissing(error)) {
      item.text = "zc $(circle-slash)";
      item.tooltip = panel(claudeMissingPanel());
      return;
    }
    const busy = busyByName(entries, sessions);
    const accounts = read ? await settle(read, entries) : null;
    const chosen = accounts ? selection(accounts, folder()) : null;
    item.text = entries.length > 0 ? statusBarText({ entries, chosen, version: installed, router }) : "zc $(warning)";
    const editorClaude = Boolean(vscode.extensions.getExtension(CLAUDE_CODE_EXTENSION));
    item.tooltip = panel(hoverPanel({ entries, chosen, busy, version: installed, error, router, sync, editorClaude }));
    offerJoins(sync).catch((error_) => log(`join request: ${error_.message}`));
    announceMoves(router);
    setJoinPoll(Boolean(sync?.enabled));
  } catch (error) {
    log(`could not read the accounts: ${error.message}`);
    item.text = "zc $(warning)";
    item.tooltip = panel(
      ["**zclaude** could not be asked about the accounts.", "", "See the zclaude output channel."].join("\n"),
    );
  }
}

/**
 * The click: a plain list of accounts to pick from.
 *
 * VS Code gives an extension no way to open an anchored popup, so the whole
 * picture lives in the hover and the click does the one thing a QuickPick is
 * good at.
 */
async function pick() {
  if (!locate()) {
    const choice = await vscode.window.showWarningMessage(
      "zclaude was not found. Install it, or set zclaude.path.",
      "Open settings",
    );
    if (choice === "Open settings") await vscode.commands.executeCommand("workbench.action.openSettings", "zclaude");
    return;
  }
  const installed = await zclaudeVersion();
  if (!isSupported(installed)) {
    await reportTooOld(installed);
    return;
  }
  const [{ entries }, { pick: auto }, sessions, accounts, router, sync] = await Promise.all([
    readEntries({ usage: true }),
    readPick(),
    readBusy(),
    readAccounts(),
    readRouter(),
    readSync(),
  ]);
  const here = folder();
  const busy = busyByName(entries, sessions);
  const current = accounts ? selection(accounts, here) : null;
  const chosen = await vscode.window.showQuickPick(
    quickPickItems({ entries, chosen: current, folder: here, auto, busy, router, sync }),
    {
      title: "zclaude",
      placeHolder: "Pick the account new Claude Code sessions start on, or an action",
      matchOnDescription: true,
    },
  );
  if (!chosen) return;
  await act(chosen, { entries });
}

/** What a chosen row does. */
async function act(chosen, { entries }) {
  switch (chosen.action) {
    case ACTIONS.routerSticky: {
      await routerOn("sticky");
      return;
    }
    case ACTIONS.routerBalanced: {
      await routerOn("balanced");
      return;
    }
    case ACTIONS.routerOff: {
      await routerOff();
      return;
    }
    case ACTIONS.off: {
      await killSwitchOff();
      return;
    }
    case ACTIONS.syncOn: {
      syncOn();
      return;
    }
    case ACTIONS.syncNow: {
      await syncNow();
      return;
    }
    case ACTIONS.syncLogin: {
      await syncLogin();
      return;
    }
    case ACTIONS.pin: {
      await pinHere();
      return;
    }
    case ACTIONS.unpin: {
      await unpin();
      return;
    }
    case ACTIONS.refresh: {
      await refreshStatusBar({ force: true });
      return;
    }
    case ACTIONS.add: {
      addProfile();
      return;
    }
    case ACTIONS.remove: {
      await removeProfile(entries);
      return;
    }
    case ACTIONS.use: {
      if (chosen.here) return;
      if (chosen.needsSignIn) {
        signInNamed(chosen.name);
        return;
      }
      await use(chosen.name);
      break;
    }
    default:
    // A section heading or anything else without an action: nothing to do.
    // (Falling through to `use` once reopened the menu for ever.)
  }
}

/** Run one zclaude command that changes something, and say so when it fails. */
async function change(args, what) {
  if (!locate()) return false;
  const result = await run(binary, args);
  if (result.ok) return true;
  log(result.stderr || result.stdout);
  tell(`Could not ${what}. See the zclaude output.`, "error");
  return false;
}

/** The machine's account, for every new session in every window and terminal. */
async function use(name) {
  if (!name) {
    await pick();
    return;
  }
  if (!(await change(["api", "use", name], `switch to ${name}`))) return;
  await refreshStatusBar();
  await offerRestart(`New Claude Code sessions start on ${name}.`);
}

/**
 * Turn the router on in a mode, after showing what it risks and getting a yes:
 * the CLI's own prompt has no terminal here, so the consent is asked for in a
 * modal with the CLI's own words, then passed on as --yes.
 */
async function routerOn(mode) {
  if (!locate()) return;
  const router = await readRouter();
  const risk = router?.risk?.[mode] ?? [];
  const answer = await vscode.window.showWarningMessage(
    `Turn the zclaude router on, ${mode}?`,
    { modal: true, detail: risk.join("\n\n") },
    "Turn it on",
  );
  if (answer !== "Turn it on") return;
  const args = ["api", "router-on", ...(mode === "balanced" ? ["--balanced"] : [])];
  if (!(await change(args, "turn the router on"))) return;
  await refreshStatusBar();
  tell(`The router is on, ${mode}. Open Claude Code sessions move onto it at their next turn boundary.`);
}

/** `zclaude sync status --json`: on or off, as whom, the last round; null from a zclaude without sync. */
async function readSync() {
  if (!binary) return null;
  const { data } = await runJson(binary, ["api", "sync"]);
  return data && typeof data === "object" ? data : null;
}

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
 * `api sync-on` and says each step (sync-commands.js editorChannel). The
 * Google page opens in the browser, the recovery passphrase is asked in VS
 * Code's own masked input box and handed to zclaude on its stdin, and a
 * machine that joins shows the code to approve, with the passphrase as the
 * other way in. Nothing says it is done before the vault is open.
 */
async function syncOn() {
  if (!locate()) return;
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
      const talk = converse(binary, ["api", "sync-on"], {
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
  await refreshStatusBar();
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
 * (`zclaude api sync-login <machine>`): one page opens listing each account
 * with its own link, to paste into the browser profile where that account is
 * signed in, and each login reaches that machine sealed to it. Progress is one
 * notification; the page's address is also written to the zclaude output.
 */
async function syncLogin() {
  if (!locate()) return;
  const machines = (await readSync())?.machines ?? [];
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
      const talk = converse(binary, ["api", "sync-login", picked.label], {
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

/** The last move across organizations this window has seen; the first read only sets it. */
let movesSeen = null;

/**
 * Say when the router moved a session to an account in another organization,
 * and whether that worked (\`zclaude router status\` keeps the tally). Each
 * move is said once; one made before this window opened is not replayed.
 */
function announceMoves(router) {
  const last = router?.moves?.last ?? null;
  const at = last?.at ?? 0;
  if (movesSeen === null || at <= movesSeen) {
    movesSeen = Math.max(movesSeen ?? 0, at);
    return;
  }
  movesSeen = at;
  const what = `${last.session} moved to ${last.account}, an account in another organization`;
  if (last.status >= 200 && last.status < 300) {
    const dropped = last.dropped ? `; ${last.dropped} thinking block${last.dropped === 1 ? "" : "s"} dropped` : "";
    tell(`zclaude: ${what}. It worked${dropped}.`);
  } else tell(`zclaude: ${what}. It failed: HTTP ${last.status}${last.error ? `, ${last.error}` : ""}.`, "error");
}

/** Join requests already asked about in this window, so each is asked once. */
const askedJoins = new Set();

/**
 * Ask about each machine waiting to join that this window has not asked about:
 * its name and the code its own screen shows, Allow or Deny. The code is the
 * check that the request is the one the person just made on that machine.
 */
async function offerJoins(sync) {
  const waiting = Array.isArray(sync?.pending) ? sync.pending : [];
  for (const request of waiting) {
    if (askedJoins.has(request.machine)) continue;
    askedJoins.add(request.machine);
    const code = `${request.code.slice(0, 3)} ${request.code.slice(3)}`;
    const answer = await vscode.window.showInformationMessage(
      `"${request.label}" asks to sync your zclaude profiles. Allow it only if its screen shows ${code}.`,
      { modal: true },
      `Allow (${code})`,
      "Deny",
    );
    if (answer === "Deny") await change(["api", "sync-deny", request.machine], `refuse ${request.label}`);
    else if (
      answer?.startsWith("Allow") &&
      (await change(["api", "sync-approve", request.machine], `approve ${request.label}`))
    )
      tell(`${request.label} is approved; it syncs within a few seconds.`);
  }
}

async function syncNow() {
  if (!(await change(["api", "sync-now"], "sync"))) return;
  await refreshStatusBar({ force: true });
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
  if (answer !== "Stop syncing" || !(await change(["api", "sync-off"], "turn sync off"))) return;
  await refreshStatusBar();
  tell("Sync is off on this machine.");
}

async function routerOff() {
  if (!(await change(["api", "router-off"], "turn the router off"))) return;
  await refreshStatusBar();
  tell(
    "The router is off. Sessions stay on the account in use and go straight to Anthropic from their next turn boundary.",
  );
}

/**
 * The kill switch (`zclaude off`): every new claude on the default login, as
 * if zclaude were not installed. Asked first, since it removes the editor's
 * process wrapper setting and routing with it; `zclaude.on` puts them back.
 */
async function killSwitchOff() {
  const answer = await vscode.window.showWarningMessage(
    "Turn zclaude off?",
    {
      modal: true,
      detail:
        'Every new Claude Code session, here and in every terminal, starts on your default login as if zclaude were not installed. Routing goes off and the router finishes the sessions still on it. Open sessions here move at their next turn boundary. Profiles stay; "zclaude: Turn zclaude back on" restores the rest.',
    },
    "Turn zclaude off",
  );
  if (answer !== "Turn zclaude off" || !(await change(["api", "off"], "turn zclaude off"))) return;
  await refreshStatusBar();
  tell("zclaude is off. New sessions start on your default login.");
}

async function killSwitchOn() {
  if (!(await change(["api", "on"], "turn zclaude back on"))) return;
  await refreshStatusBar();
  tell("zclaude is on again.");
}

/** Pin the open folder to an account, asked for when not given. */
async function pinHere(name) {
  const here = folder();
  if (!here) {
    tell("Open a folder first: a pin belongs to a folder.");
    return;
  }
  let chosen = name;
  if (!chosen) {
    const { entries } = await readEntries();
    chosen = await vscode.window.showQuickPick(
      entries.map((entry) => (entry.name === DEFAULT_LOGIN ? DEFAULT_LOGIN : entry.name)),
      { placeHolder: `Pin ${here} to which account?` },
    );
    if (!chosen) return;
  }
  if (!(await change(["api", "pin", chosen, "--dir", here], `pin this folder to ${chosen}`))) return;
  await refreshStatusBar();
  await offerRestart(`Claude Code sessions in this folder start on ${chosen}.`);
}

async function unpin() {
  const here = folder();
  if (!here || !(await change(["api", "unpin", "--dir", here], "unpin this folder"))) return;
  await refreshStatusBar();
  await offerRestart("This folder follows the machine's account again.");
}

/**
 * Sessions already open keep the account they started on until their process
 * restarts. Restarting the extension host restarts them, and Claude Code's
 * `continueAfterReload` carries each one on from where it was, now on the new
 * account, with its transcript shared between profiles that share history.
 */
async function offerRestart(message) {
  const choice = await vscode.window.showInformationMessage(
    `${message} Open sessions keep their account until they restart.`,
    "Restart sessions now",
  );
  if (choice === "Restart sessions now") await vscode.commands.executeCommand("workbench.action.restartExtensionHost");
}

async function installShims() {
  if (!(await change(["api", "shims"], "install the claude shims"))) return;
  await refreshStatusBar();
  await offerRestart("Claude Code sessions in this editor now follow `zclaude use`.");
}

/**
 * zclaude 0.3 pinned a workspace by writing CLAUDE_CONFIG_DIR into
 * `claudeCode.environmentVariables`. Claude Code honours that setting only in
 * user settings, and a config directory there would also outrank every choice
 * zclaude makes now. So a workspace entry becomes a folder pin, a user entry
 * becomes the active account, and the entry goes. A directory zclaude does not
 * know is someone else's and stays.
 */
async function migrateVariables(accounts, entries) {
  let moved = false;
  const config = vscode.workspace.getConfiguration("claudeCode");
  const inspected = config.inspect(ENV_SETTING);
  const here = folder();
  const scopes = [
    { value: inspected?.workspaceValue, target: vscode.ConfigurationTarget.Workspace, local: true },
    { value: inspected?.globalValue, target: vscode.ConfigurationTarget.Global, local: false },
  ];
  for (const { value, target, local } of scopes) {
    const name = profileForDir(configDirOf(value), entries);
    if (!name) continue;
    if (local) {
      if (!here || !(await change(["api", "pin", name, "--dir", here], `move this workspace's pin to ${name}`)))
        continue;
    } else if (
      accounts.active === DEFAULT_LOGIN &&
      !(await change(["api", "use", name], `make ${name} the active account`))
    ) {
      continue;
    }
    await config.update(ENV_SETTING, withoutConfigDir(value) ?? undefined, target);
    log(`moved CLAUDE_CONFIG_DIR for ${name} out of claudeCode.${ENV_SETTING}.`);
    moved = true;
  }
  return moved;
}

/**
 * Move a 0.3 pin out of the editor's settings, once per refresh. Returns the
 * accounts to show: read again when a migration moved a pin or the active
 * account, so the bar never shows the state before it.
 */
async function settle(accounts, entries) {
  try {
    if (await migrateVariables(accounts, entries)) return (await readAccounts()) ?? accounts;
  } catch (error) {
    log(`could not update Claude Code's settings: ${error.message}`);
  }
  return accounts;
}

/**
 * Sign one profile in, for a row whose login has expired.
 *
 * The flow opens a browser and waits on a code coming back, which an extension
 * has nowhere to host, so the editor opens a terminal with the command typed.
 * @param {string} name
 */
function signInNamed(name) {
  zclaudeTerminal(`zclaude: sign in ${name}`, ["account", "login", name]);
}

/** Signing in needs a browser and a terminal, so this opens one. */
function addProfile() {
  zclaudeTerminal("zclaude: add account", ["account", "add"]);
}

async function removeProfile(entries) {
  const names = profilesOf(entries).map((profile) => profile.name);
  if (names.length === 0) {
    tell("There are no profiles to remove.");
    return;
  }
  const name = await vscode.window.showQuickPick(names, { placeHolder: "Remove which profile?" });
  if (!name) return;
  const confirm = await vscode.window.showWarningMessage(
    `Remove "${name}"? Its login, transcripts and settings are deleted. Shared items are left alone.`,
    { modal: true },
    "Remove",
  );
  if (confirm !== "Remove") return;
  const result = await run(binary, ["api", "remove", name]);
  if (!result.ok) {
    log(result.stderr || result.stdout);
    tell(`Could not remove "${name}". See the zclaude output.`, "error");
    return;
  }
  await refreshStatusBar();
}

/**
 * Say something, without waiting to be acknowledged: showInformationMessage
 * resolves when the notification is dismissed, not when it appears.
 */
function tell(message, kind = "info") {
  const show = kind === "error" ? vscode.window.showErrorMessage : vscode.window.showInformationMessage;
  Promise.resolve(show(message)).catch(() => {});
}

function log(text) {
  output ??= vscode.window.createOutputChannel("zclaude");
  output.appendLine(text.trimEnd());
}

function activate(context) {
  item = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 100);
  item.command = "zclaude.pick";
  item.name = "zclaude account";
  item.text = "zc";
  item.tooltip = "zclaude: click to choose the account Claude Code sessions start on";
  // Visible before anything is asked of the disk or of zclaude. Nothing below
  // this line is allowed to decide whether the item exists.
  item.show();
  modeItem = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 99);
  modeItem.command = "zclaude.cycleMode";
  modeItem.name = "zclaude permission mode";
  context.subscriptions.push(
    item,
    modeItem,
    vscode.commands.registerCommand("zclaude.cycleMode", () => cycleMode()),
    vscode.commands.registerCommand("zclaude.pick", () => pick()),
    vscode.commands.registerCommand("zclaude.refresh", () => refreshStatusBar({ force: true })),
    vscode.commands.registerCommand("zclaude.use", (name) => use(name)),
    vscode.commands.registerCommand("zclaude.pinHere", (name) => pinHere(name)),
    vscode.commands.registerCommand("zclaude.unpin", () => unpin()),
    vscode.commands.registerCommand("zclaude.install", () => installShims()),
    vscode.commands.registerCommand("zclaude.routerOn", async () => {
      const mode = await vscode.window.showQuickPick(
        [
          { label: "sticky", description: "each session on its own account; subagents on your alternates" },
          { label: "balanced", description: "the main agent spread across your accounts by the room each has" },
        ],
        { placeHolder: "How should the router treat your Anthropic accounts?" },
      );
      if (mode) await routerOn(mode.label);
    }),
    vscode.commands.registerCommand("zclaude.routerOff", () => routerOff()),
    vscode.commands.registerCommand("zclaude.off", () => killSwitchOff()),
    vscode.commands.registerCommand("zclaude.on", () => killSwitchOn()),
    vscode.commands.registerCommand("zclaude.syncOn", () => syncOn()),
    vscode.commands.registerCommand("zclaude.syncLogin", () => syncLogin()),
    vscode.commands.registerCommand("zclaude.syncNow", () => syncNow()),
    vscode.commands.registerCommand("zclaude.syncOff", () => syncOff()),
    vscode.commands.registerCommand("zclaude.signIn", (name) => signInNamed(name)),
    vscode.commands.registerCommand("zclaude.add", () => addProfile()),
    vscode.commands.registerCommand("zclaude.remove", async () => removeProfile((await readEntries()).entries)),
    vscode.workspace.onDidChangeConfiguration((event) => {
      if (
        event.affectsConfiguration(`claudeCode.${ENV_SETTING}`) ||
        event.affectsConfiguration(`claudeCode.${WRAPPER_SETTING}`)
      )
        refreshStatusBar().catch(() => {});
    }),
    vscode.window.onDidChangeWindowState((state) => {
      if (!state.focused) return;
      refreshStatusBar().catch(() => {});
      refreshMode().catch(() => {});
    }),
  );
  refreshStatusBar().catch(() => {});
  refreshMode().catch(() => {});
  // Nothing is polled until a refresh finds sync on (readSync is too small to
  // be worth a call while sync is off, and `api sync` is not free).
}

/**
 * A machine asking to join is waiting on someone; this window's own refreshes
 * come only with focus, so while sync is on its state alone is read every
 * JOIN_POLL_MS. With sync off there is nothing to approve and no poll.
 */
function setJoinPoll(on) {
  if (on && !joinPoll) {
    joinPoll = setInterval(() => {
      readSync()
        .then((sync) => {
          offerJoins(sync);
          if (!sync?.enabled) setJoinPoll(false);
        })
        .catch(() => {});
    }, JOIN_POLL_MS);
    // Never the reason a process stays alive (the extension host ends when the window does).
    joinPoll.unref?.();
  } else if (!on && joinPoll) {
    clearInterval(joinPoll);
    joinPoll = null;
  }
}

/** How often a window with sync on looks for machines asking to join: one small zclaude call. */
const JOIN_POLL_MS = 20_000;
let joinPoll = null;

function deactivate() {
  if (joinPoll) clearInterval(joinPoll);
  item?.dispose();
  output?.dispose();
}

module.exports = { activate, deactivate };
