// `zclaude sync`: sign in with Google, join the vault, and keep this machine's
// profiles in step with every other machine in it.
//
//   sync on            sign in (browser). The first machine creates the vault and sets a recovery
//                      passphrase once; every other one is approved by a machine already syncing
//   sync approve [m]   let a machine that asked to join have the vault key
//   sync deny <m>      refuse a machine's request
//   sync status        off, signed out, or on as whom; this machine; the last round
//   sync now           one round now
//   sync off           stop syncing here: forget the Google sign-in, the vault key and this
//                      machine's device key, and its local journal
//   sync off --forget  also delete this machine's journal from the vault
//   sync off --erase   delete the whole vault from Drive, for every machine (asks first)
//   sync token <name>  give a Claude account a one-year token, which is what syncs for it
//
// A Claude account syncs as a one-year `claude setup-token` token, installed
// on each machine as that profile's own login (sync/tokens.js). The recovery
// passphrase is typed in a terminal only, on the first machine, and is used
// again only when no machine is left to approve a new one.

import { randomUUID } from "node:crypto";
import { rm } from "node:fs/promises";
import { join } from "node:path";

import { password } from "@inquirer/prompts";

import { openUrl } from "./browser.js";
import { printView, style } from "./ui/panel.js";
import { promptForCallback } from "./callback/paste.js";
import { requireClaude, runClaude } from "./claude.js";
import { acquire } from "./credentials/locks.js";
import { EXIT, InterruptedError, usageError } from "./errors.js";
import { log, logsDir } from "./logger.js";
import { getRegistered, listRegistered } from "./profiles/registry.js";
import { checkOwner, loginName, mintLogin, sealLogin, sendLogin } from "./sync/remote-login.js";
import { freePort, sshJoin } from "./sync/remote-join.js";
import { BadPassphrase, MIN_PASSPHRASE, decodeKey, encodeKey, unlockKeyring } from "./sync/crypto.js";
import { connect } from "./sync/connect.js";
import {
  REQUEST_TTL_MS,
  approve,
  deny,
  deviceKey,
  leaveVault,
  listDevices,
  pendingRequests,
  publishDevice,
} from "./sync/devices.js";
import { freshFsm, isOn, ownJournalPath, readSyncState, syncRound, updateSyncState } from "./sync/engine.js";
import { SignedOut, createAuth, createDrive, signIn } from "./sync/google.js";
import { syncDir } from "./sync/paths.js";
import { changeMarkPath, readSecret, removeSecret, writeSecret } from "./sync/secrets.js";
import { SYNC_SERVICE } from "./sync/service.js";
import { AGENT_FLAG, KEYS_SERVICE, serveKeys } from "./sync/keys-agent.js";
import { TOKEN_WARNING_MS } from "./sync/tokens.js";
import { obtainVaultKey, showCode } from "./sync/vault.js";
import { SIGNED_OUT_MESSAGE, startSyncWatch } from "./sync/watch.js";
import { confirmChoice } from "./ui/wizard.js";
import { info, paint, success, warn } from "./ui/log.js";
import { guard, withSignal } from "./ui/prompt.js";

const SUBCOMMANDS = Object.freeze([
  "on",
  "add",
  "status",
  "now",
  "off",
  "login",
  "token",
  "watch",
  "keys",
  "approve",
  "deny",
]);
/** Tries at the passphrase before `sync on` gives up; the passphrase is only ever checked here, on this machine. */
const PASSPHRASE_TRIES = 3;
/** How long a Claude setup token lasts, as Anthropic issues it. */
const TOKEN_LIFE_MS = 365 * 86_400_000;
/** The sync record's lock: `sync off` takes it, so a round in flight finishes first. */
const lockPath = (env) => join(syncDir(env), "lock");

function askPassphrase(message, signal = null) {
  return guard(password({ message, mask: "•" }, { signal: withSignal(signal ?? undefined) }));
}

/** A new passphrase, typed twice. */
async function newPassphrase() {
  info(`One step left: choose a recovery passphrase (at least ${MIN_PASSPHRASE} characters).`);
  info(
    "  Other machines join when one that syncs approves them; this is the way in when none can. It is never stored or sent, and nobody can reset it: keep it in your password manager.",
  );
  for (;;) {
    const first = await askPassphrase("Sync passphrase");
    if (first.length < MIN_PASSPHRASE) {
      warn(`That is ${first.length} characters; it needs at least ${MIN_PASSPHRASE}.`);
      continue;
    }
    if ((await askPassphrase("The same passphrase again")) === first) return first;
    warn("The two did not match. Again.");
  }
}

/** The vault key from the recovery passphrase, asked up to PASSPHRASE_TRIES times, until `signal` aborts. */
async function unlockWithPassphrase(keyring, signal) {
  for (let attempt = 1; ; attempt += 1) {
    try {
      return await unlockKeyring(
        keyring,
        await askPassphrase("Recovery passphrase (or wait for the approval)", signal),
      );
    } catch (error) {
      // The approval arrived and cancelled the prompt: not a failure.
      if (signal.aborted) return null;
      if (!(error instanceof BadPassphrase) || attempt >= PASSPHRASE_TRIES) throw error;
      warn(error.message);
    }
  }
}

const cyan = (text) => paint(text, "cyan", process.stderr);

/**
 * The editor's side of `sync on` (`zclaude api sync-on`): each step goes out
 * on stdout as one JSON line, and what only the person can give (the recovery
 * passphrase) comes back on stdin, one line each. The editor asks for it in
 * its own masked input box, so nothing depends on finding a terminal; the
 * passphrase still never leaves this machine's two processes.
 */
export function editorChannel(input = process.stdin, output = process.stdout) {
  const lines = [];
  const waiting = [];
  let buffer = "";
  let ended = false;
  input.setEncoding("utf8");
  input.on("data", (chunk) => {
    buffer += chunk;
    for (let at = buffer.indexOf("\n"); at !== -1; at = buffer.indexOf("\n")) {
      const line = buffer.slice(0, at).replace(/\r$/u, "");
      buffer = buffer.slice(at + 1);
      const resolve = waiting.shift();
      if (resolve) resolve(line);
      else lines.push(line);
    }
  });
  input.on("end", () => {
    ended = true;
    for (const resolve of waiting.splice(0)) resolve(null);
  });
  return {
    say: (event) => output.write(`${JSON.stringify(event)}\n`),
    /** The next line, or null when the editor closed the channel or `signal` aborted. */
    next: (signal = null) => {
      if (lines.length > 0) return Promise.resolve(lines.shift() ?? null);
      if (ended || signal?.aborted) return Promise.resolve(null);
      return new Promise((resolve) => {
        waiting.push(resolve);
        signal?.addEventListener(
          "abort",
          () => {
            const index = waiting.indexOf(resolve);
            if (index !== -1) waiting.splice(index, 1);
            resolve(null);
          },
          { once: true },
        );
      });
    },
    close: () => input.pause(),
  };
}

/** The editor's new passphrase: asked for, and asked again while it is too short. */
async function editorNewPassphrase(editor) {
  editor.say({ event: "passphrase", kind: "new", min: MIN_PASSPHRASE });
  for (;;) {
    const given = await editor.next();
    if (given === null) throw new InterruptedError("Cancelled.");
    if (given.length >= MIN_PASSPHRASE) return given;
    editor.say({
      event: "passphrase",
      kind: "new",
      min: MIN_PASSPHRASE,
      error: `at least ${MIN_PASSPHRASE} characters`,
    });
  }
}

/** The editor's recovery passphrase while joining: only if the person chooses it over waiting for the approval. */
async function editorRecoveryPassphrase(editor, keyring, signal) {
  for (let attempt = 1; ; attempt += 1) {
    const given = await editor.next(signal);
    if (given === null) return null;
    try {
      return await unlockKeyring(keyring, given);
    } catch (error) {
      if (!(error instanceof BadPassphrase) || attempt >= PASSPHRASE_TRIES) throw error;
      editor.say({ event: "passphrase", kind: "recovery", error: error.message, left: PASSPHRASE_TRIES - attempt });
    }
  }
}

/**
 * Sign in with Google, in this machine's browser or, over SSH, by pasting the
 * address the browser lands on. Returns Google's tokens.
 */
function signInToGoogle({ env, options }, signInImpl, editor = null) {
  info(
    "Gramini runs no server for sync. Your profiles are encrypted here and kept in a private zclaude folder in your own Google Drive: https://gramini.com/privacy/zclaude",
  );
  // Over SSH the browser runs on another machine and cannot reach this one's
  // loopback, so the address it lands on is pasted back instead.
  const remote = Boolean(options.noBrowser || options.paste);
  // The editor opens the page itself (vscode.env.openExternal), which works in
  // remote windows too.
  // A fixed callback port is an SSH tunnel's (`zclaude sync add` on the machine with the browser).
  const port = Number(options.callbackPort) || 0;
  if (editor)
    return signInImpl({
      env,
      openUrl: () => {},
      onUrl: (url) => editor.say({ event: "open", url }),
      paste: null,
      returnTo: port ? "the terminal" : "VS Code",
      port,
    });
  if (!remote) info("Opening Google sign-in in your browser…");
  return signInImpl({
    env,
    openUrl: remote ? () => {} : (url) => openUrl(url, { env }),
    onUrl: (url) => info(whereToOpen(url, remote)),
    paste: remote
      ? (signal) => promptForCallback({ signal, message: "Paste the http://127.0.0.1... address from the browser:" })
      : null,
  });
}

/** What to tell the person about the sign-in page, by browser or pasted address. */
function whereToOpen(url, remote) {
  return remote
    ? `Open this in any browser and allow access: ${cyan(url)}\nThe browser then shows an address starting http://127.0.0.1 that does not load; paste that address here.`
    : `If no browser opened, visit: ${cyan(url)}`;
}

async function cmdOn(
  { env, options },
  { interactive, service, signIn: signInImpl, round, obtainKey, driveOf, editor: givenEditor = null },
) {
  const editor = options.editor ? (givenEditor ?? editorChannel()) : null;
  if (!interactive && !editor)
    throw usageError(
      "`zclaude sync on` signs in through your browser and may ask for the recovery passphrase, so it needs a terminal.",
    );
  try {
    return await turnOn({ env, options, editor }, { service, signInImpl, round, obtainKey, driveOf });
  } finally {
    editor?.close();
  }
}

async function turnOn({ env, options, editor }, { service, signInImpl, round, obtainKey, driveOf }) {
  const signed = await signInToGoogle({ env, options }, signInImpl, editor);
  await writeSecret("google", JSON.stringify({ refreshToken: signed.refreshToken, email: signed.email }), { env });
  success(`Signed in to Google as ${signed.email ?? "your account"}.`);
  editor?.say({ event: "signed-in", email: signed.email ?? null });

  const drive = driveOf(signed.refreshToken, env);
  const state = await readSyncState(env);
  const device = await deviceKey({ env });
  const stored = await readSecret("vault", { env }).catch(() => null);
  const me = { machine: state.machine, label: state.label, publicKey: device.publicKey };
  // Ctrl-C while waiting for the approval withdraws the request.
  const stop = new AbortController();
  const interrupted = () => stop.abort();
  process.once("SIGINT", interrupted);
  let opened;
  try {
    opened = await obtainKey(drive, {
      stored,
      me,
      device,
      askNewPassphrase: editor ? () => editorNewPassphrase(editor) : newPassphrase,
      askRecoveryPassphrase: editor
        ? (keyring, signal) => editorRecoveryPassphrase(editor, keyring, signal)
        : unlockWithPassphrase,
      onJoin: ({ code, askPassphrase: phrase }) => {
        editor?.say({ event: "join", code, machine: me.machine, label: me.label, passphrase: Boolean(phrase) });
        info(`This machine asks to join your vault as "${me.label}".`);
        info(
          `Approve it on a machine already syncing: VS Code's zclaude item asks, or run \`zclaude sync approve\` there. Its screen will show the code ${cyan(code)}; approve only if it matches.`,
        );
        if (phrase) info("Or type the recovery passphrase here.");
      },
      signal: stop.signal,
    });
  } finally {
    process.removeListener("SIGINT", interrupted);
  }
  if (!opened.vaultKey) {
    if (stop.signal.aborted) throw new InterruptedError("Cancelled.");
    throw usageError(
      opened.why === "expired"
        ? `Nobody approved this machine in ${REQUEST_TTL_MS / 60_000} minutes. Run \`zclaude sync on\` to ask again.`
        : "The request to join was refused or withdrawn; run `zclaude sync on` to ask again.",
    );
  }
  const said = {
    created: "Vault created in your Drive's zclaude folder.",
    approved: "Approved: this machine has the vault key.",
    recovered: "The recovery passphrase opened the vault.",
    kept: "This machine already held this vault's key.",
  };
  success(said[opened.how]);
  if (opened.existed === false && opened.how !== "created")
    info("Another machine created the vault a moment before this one; the recovery passphrase is the one set there.");
  await writeSecret("vault", encodeKey(opened.vaultKey), { env });
  await publishDevice(drive, me);
  // A new session: a running watch sees it and starts again (sync/watch.js).
  await updateSyncState(
    () => ({ email: signed.email, session: randomUUID(), fsm: { ...freshFsm(), state: "idle" } }),
    env,
  );
  const result = await round({ drive, env, vaultKey: opened.vaultKey });
  const installed = await service.install({ env, logDir: logsDir(env) });
  if (installed.installed) {
    info(
      "A background service keeps this machine in step from now on, checking every 30 seconds; `zclaude sync now` runs a round at once.",
    );
  } else {
    warn(
      `Sync could not install its background service (${installed.detail}); run \`zclaude sync now\` to sync by hand.`,
    );
  }
  reportRound(result);
  reportTokenGaps((await readSyncState(env)).tokens);
  editor?.say({
    event: "done",
    how: opened.how,
    email: signed.email ?? null,
    service: installed.installed,
    machine: me.machine,
    label: me.label,
  });
  return EXIT.OK;
}

function reportTokenGaps({ missing, expiring }) {
  if (missing.length > 0) {
    info(
      `Claude accounts with no synced token yet: ${missing.join(", ")}. On a machine where each is signed in, \`zclaude sync token <account>\` gives it one, so your other machines can use it.`,
    );
  }
  if (expiring.length > 0)
    warn(
      `Synced tokens ending within ${TOKEN_WARNING_MS / 86_400_000} days: ${expiring.join(", ")}; run \`zclaude sync token <account>\` again.`,
    );
}

function reportRound(result) {
  for (const line of result.applied) info(`  ${line}`);
  if (result.pushed.length > 0)
    info(`  sent ${result.pushed.length} change${result.pushed.length === 1 ? "" : "s"} from this machine`);
  for (const key of result.conflicts)
    warn(`  ${key} changed here and on another machine; this machine's change was kept`);
  success(`In step with ${result.machines.length} machine${result.machines.length === 1 ? "" : "s"}.`);
}

async function cmdNow({ env }, { connect: connectImpl, round }) {
  const connected = await connectImpl(env);
  const state = await readSyncState(env);
  if (!isOn(state)) throw usageError("Sync is off on this machine.", "`zclaude sync on` turns it on.");
  if (!connected) {
    await updateSyncState(() => ({ fsm: { ...state.fsm, state: "signed_out" }, lastError: SIGNED_OUT_MESSAGE }), env);
    throw usageError(SIGNED_OUT_MESSAGE);
  }
  try {
    reportRound(await round({ drive: connected.drive, env }));
    return EXIT.OK;
  } catch (error) {
    if (error instanceof SignedOut) {
      await updateSyncState(() => ({ fsm: { ...state.fsm, state: "signed_out" }, lastError: error.message }), env);
      throw usageError(error.message);
    }
    await updateSyncState(() => ({ lastError: error.message }), env);
    throw error;
  }
}

/**
 * `sync status`: the sync record and nothing else. No secret is read and
 * Drive is not asked, so the editor can call it (as `api sync`) as often as
 * it likes; what the record says is what the last round or the watch found.
 */
async function cmdStatus({ env, options }) {
  const state = await readSyncState(env);
  const summary = {
    enabled: isOn(state),
    state: state.fsm.state,
    email: state.email,
    machine: { id: state.machine, label: state.label },
    lastSync: state.lastSync,
    lastError: state.lastError,
    keys: Object.keys(state.applied).length,
    tokens: state.tokens,
    // Machines asking to join: what the editor offers to approve.
    pending: state.pending,
    // Every machine in the vault but this one: what `sync login` and the editor sign in.
    machines: state.devices.filter((one) => one.machine !== state.machine),
  };
  if (options.json) {
    process.stdout.write(`${JSON.stringify(summary, null, 2)}\n`);
    return EXIT.OK;
  }
  printView(syncView(state, summary));
  return EXIT.OK;
}

/** The next command for sync's state. */
function syncHint(on, fsm) {
  if (on) return "Sync now: `zclaude sync now` · stop: `zclaude sync off`";
  if (fsm === "signed_out") return "Sign in again: `zclaude sync on`";
  return "Turn it on: `zclaude sync on` (sign in with Google; the first machine sets a recovery passphrase)";
}

/** `sync status` as a view: off, signed out or on as whom, this machine, the last round, and who waits to join. */
function syncView(state, summary) {
  const grey = (text) => style(text, "grey");
  const on = summary.enabled;
  const title = on ? `Sync on · ${state.email}` : state.fsm.state === "signed_out" ? "Sync signed out" : "Sync off";
  const fix = grey("→ zclaude sync token <account>");
  const { missing, expiring } = summary.tokens;
  const notes = [
    state.fsm.state === "signed_out" ? (state.lastError ?? SIGNED_OUT_MESSAGE) : null,
    state.fsm.state === "waiting" ? `the last round failed: ${state.lastError}; it tries again after a pause` : null,
    on && missing.length > 0 ? `no synced token yet for ${missing.join(", ")}   ${fix}` : null,
    on && expiring.length > 0 ? `synced tokens ending soon: ${expiring.join(", ")}   ${fix}` : null,
  ].filter(Boolean);
  return {
    title,
    rows: [
      // The machine's id is only kept once sync is on; before that it is drawn afresh each time.
      on ? { label: "machine", value: `${state.label} ${grey(state.machine.slice(0, 8))}` } : null,
      state.lastSync ? { label: "last", value: `${state.lastSync} ${grey(`· ${summary.keys} items in step`)}` } : null,
      ...state.pending.map((one) => ({
        label: "joining",
        value: `${one.label} ${grey(`code ${showCode(one.code)}`)}`,
        action: `zclaude sync approve ${one.machine}`,
      })),
    ],
    notes,
    hint: syncHint(on, state.fsm.state),
  };
}

/**
 * What `sync off` does in Drive: with --erase the whole vault, after the
 * person says so (false when they did not); otherwise this machine's device
 * record, request and grant, and with --forget its journal. Then the sign-in
 * is revoked at Google.
 */
async function clearDrive(connected, machine, { erase, forget, yes, interactive }) {
  const files = await connected.drive.list();
  if (erase && !(await eraseConfirmed({ yes, interactive }))) return false;
  if (erase) {
    for (const file of files) await connected.drive.remove(file.id);
    info("The vault was deleted from Drive.");
  } else {
    const gone = await leaveVault(connected.drive, machine, { journal: forget, files });
    if (forget && gone > 0) info("This machine's journal was deleted from the vault.");
  }
  await connected.auth.revoke();
  return true;
}

async function eraseConfirmed({ yes, interactive }) {
  if (yes) return true;
  if (!interactive) throw usageError("Erasing the vault for every machine needs --yes.");
  return (
    (await confirmChoice(
      "Delete the vault from Drive? Every machine stops syncing, and profiles stay as they are on each.",
      [
        { name: "Delete it", value: "yes" },
        { name: "Keep it", value: "no" },
      ],
      "no",
    )) === "yes"
  );
}

/**
 * `sync off`: this machine leaves the vault. In Drive it loses its device
 * record, request and grant, and with --forget its journal (with --erase,
 * everything); here it loses the sign-in, the vault key, the device key, its
 * local journal and every field of its record, so nothing is left that a later
 * `sync on` could upload again. The machine gets a new id.
 */
async function cmdOff({ env, interactive, options }, { connect: connectImpl, service }) {
  const connected = await connectImpl(env);
  const release = await acquire(lockPath(env), { staleMs: 120_000, timeoutMs: 30_000 });
  try {
    const state = await readSyncState(env);
    if (!connected && (options.forget || options.erase)) {
      warn("This machine is not signed in, so nothing can be deleted from Drive; its journal, if any, stays there.");
    }
    if (connected && !(await clearDrive(connected, state.machine, { ...options, interactive }))) return EXIT.OK;
    for (const which of ["google", "vault", "device"]) await removeSecret(which, { env }).catch(() => {});
    await rm(ownJournalPath(env), { force: true });
    await rm(changeMarkPath(env), { force: true });
    await updateSyncState(
      () => ({
        machine: randomUUID(),
        email: null,
        session: null,
        fsm: freshFsm(),
        pageToken: null,
        clock: null,
        applied: {},
        lastSync: null,
        lastError: null,
        fingerprint: null,
        pending: [],
        tokens: { missing: [], expiring: [] },
      }),
      env,
    );
  } finally {
    await release();
  }
  await service.uninstall({ env }).catch((error) => log.warn("sync", "service not removed", { error }));
  await KEYS_SERVICE.uninstall({ env }).catch((error) => log.warn("sync", "keys agent not removed", { error }));
  success("Sync is off on this machine; its profiles stay as they are.");
  return EXIT.OK;
}

/**
 * Give a Claude account a one-year token (`claude setup-token`, run under that
 * profile so the browser sign-in is for its account), which is what syncs for
 * it: a normal login's refresh token rotates, and two machines sharing one
 * would sign each other out.
 */
async function cmdToken({ env, interactive, args }) {
  const [name] = args;
  if (!name) throw usageError("Which account?", "zclaude sync token <name>");
  const record = await getRegistered(name, env);
  if (!record) throw usageError(`There is no profile named "${name}".`);
  if (record.provider !== "anthropic") throw usageError(`"${name}" is not a Claude account; only those need a token.`);
  if (!interactive) throw usageError("`zclaude sync token` signs in through the browser, so it needs a terminal.");
  info(`Claude Code now asks you to sign in to ${name}'s account and prints a token that lasts a year.`);
  await runClaude(requireClaude({ env }), ["setup-token"], { ...env, CLAUDE_CONFIG_DIR: record.dir });
  const token = (await password({ message: "Paste the token it printed (sk-ant-oat…)", mask: "•" })).trim();
  if (!/^sk-ant-oat0\d-[\w-]{20,}$/u.test(token))
    throw usageError("That does not look like a Claude token (sk-ant-oat01-…).");
  const now = Date.now();
  await writeSecret(
    `token:${name}`,
    JSON.stringify({
      token,
      createdAt: new Date(now).toISOString(),
      expiresAt: new Date(now + TOKEN_LIFE_MS).toISOString(),
    }),
    { env },
  );
  log.info("sync", "claude token stored", { profile: name });
  success(`${name} has a one-year token; it syncs to your other machines with the next round.`);
  return EXIT.OK;
}

/**
 * `sync add <ssh-host> [--no-login]`: join a machine reached over SSH to the
 * vault and sign its Claude accounts in, all from here (sync/remote-join.js).
 * Its Google sign-in opens in this browser and returns to it through an SSH
 * tunnel; its join is approved here when the code it reports over this SSH
 * session is the code of the request in the vault; then `sync login` signs
 * its Claude accounts in from this browser.
 */
async function cmdAdd({ env, options, args }, deps) {
  const [host] = args;
  if (!host) throw usageError("Which machine?", "zclaude sync add <host>, as you would `ssh` to it.");
  const { drive, vaultKey } = await inVault(env, deps.connect);
  const me = await readSyncState(env);
  const port = await freePort();
  info(
    `Joining ${host} over SSH. Google's sign-in opens here; sign in as ${me.email ?? "the account this machine syncs as"}.`,
  );
  const joined = await (deps.sshJoin ?? sshJoin)({
    host,
    port,
    openUrl: (url) => openUrl(url, { env }),
    onSignedIn: (email) => {
      // Another Google account would make the machine a vault of its own.
      if (email && me.email && email !== me.email)
        throw usageError(
          `${host} signed in to Google as ${email}, but this machine syncs as ${me.email}.`,
          "Run it again and choose that account.",
        );
    },
    onJoin: (event) => approveJoin(drive, vaultKey, event, { self: me.machine, sleep: deps.sleep ?? delay }),
  });
  success(`${joined.label ?? host} is syncing (${joined.how}).`);
  if (options.noLogin) return EXIT.OK;
  return signInMachine(
    { env, options, args: [joined.machine ?? host], editor: null },
    {
      connectImpl: deps.connect,
      mint: deps.mint ?? mintLogin,
      waitMs: deps.waitMs ?? PICKUP_WAIT_MS,
      sleep: deps.sleep ?? delay,
    },
  );
}

/**
 * Approve the joining machine's request once it is in the vault, and only if
 * its code is the one the machine reported over SSH; a different code means
 * the request in the vault is not that machine's, and it is refused.
 */
async function approveJoin(drive, vaultKey, { machine, code, label }, { self, sleep, tries = 20 }) {
  for (let attempt = 0; attempt < tries; attempt += 1) {
    const request = (await pendingRequests(drive, { self })).find((one) => one.machine === machine);
    if (request) {
      if (request.code !== code) {
        await deny(drive, machine);
        throw usageError(`The request in the vault does not show ${label}'s code; it was refused.`);
      }
      const answer = await approve(drive, request, vaultKey);
      if (answer !== "granted" && answer !== "already")
        throw usageError(`${label}'s request could not be approved (${answer}).`);
      info(`Approved ${label} (code ${showCode(code)}).`);
      return;
    }
    await sleep(1500);
  }
  throw usageError(`${label}'s request to join never reached the vault.`);
}

/** How long `sync login` waits for the other machine to pick its logins up (it wakes every 30 s). */
const PICKUP_WAIT_MS = 90_000;
const PICKUP_POLL_MS = 5000;

/**
 * `sync login <machine> [account...] [--replace]`: sign another machine's
 * Claude accounts in from this machine's browser (sync/remote-login.js). Each
 * account in turn: its sign-in opens here, the login is checked against the
 * profile's account and organisation, sealed to that machine and left in the
 * vault; then this waits a little for the machine to pick them up. With
 * --editor (`api sync-login`) each step is a JSON line for VS Code instead.
 */
async function cmdLogin(
  { env, options, args },
  { connect: connectImpl, editor: givenEditor = null, mint = mintLogin, waitMs = PICKUP_WAIT_MS, sleep = delay },
) {
  const editor = options.editor ? (givenEditor ?? editorChannel()) : null;
  try {
    return await signInMachine({ env, options, args, editor }, { connectImpl, mint, waitMs, sleep });
  } finally {
    editor?.close();
  }
}

const delay = (ms) =>
  new Promise((resolve) => {
    setTimeout(resolve, ms);
  });

/** The machine a name means: its label, its id, or the start of either. */
function machineNamed(devices, wanted) {
  const lower = String(wanted).toLowerCase();
  return (
    devices.find((one) => one.machine === wanted || one.label.toLowerCase() === lower) ??
    devices.find((one) => one.machine.startsWith(wanted) || one.label.toLowerCase().startsWith(lower)) ??
    null
  );
}

/** The Claude accounts to sign in: the ones named, or every Claude profile here. */
async function accountsToSign(env, names) {
  const claude = (await listRegistered(env)).filter((one) => one.provider === "anthropic" && one.dir);
  if (names.length === 0) return claude;
  return names.map((name) => {
    const found = claude.find((one) => one.name === name);
    if (!found)
      throw usageError(
        `"${name}" is not a Claude profile here.`,
        `One of: ${claude.map((one) => one.name).join(", ")}.`,
      );
    return found;
  });
}

async function signInMachine({ env, options, args, editor }, { connectImpl, mint, waitMs, sleep }) {
  const [wanted, ...names] = args;
  const { state, drive, target } = await machineToSign(env, wanted, connectImpl);
  const accounts = await accountsToSign(env, names);
  const sent = [];
  const failed = [];
  for (const [index, record] of accounts.entries()) {
    const step = { index, total: accounts.length, record, target, from: state.machine };
    const outcome = await signOne(drive, step, { env, options, editor, mint });
    if (outcome.why) failed.push({ name: record.name, why: outcome.why });
    else sent.push(record.name);
  }
  const waiting = await awaitPickup(drive, target, sent, { waitMs, sleep, editor });
  const installed = sent.filter((name) => !waiting.includes(name));
  if (editor) {
    editor.say({ event: "done", machine: target.label, installed, waiting, failed });
    return EXIT.OK;
  }
  reportLogins({ target, total: accounts.length, installed, waiting, failed });
  return failed.length > 0 ? EXIT.USAGE : EXIT.OK;
}

/** This machine's sync record, its Drive, and the machine a name means, or a usage error naming the choices. */
async function machineToSign(env, wanted, connectImpl) {
  const state = await readSyncState(env);
  if (!isOn(state)) throw usageError("Sync is off on this machine.", "`zclaude sync on` first.");
  const connected = await connectImpl(env);
  if (!connected) throw usageError("This machine is signed out of Google.", "`zclaude sync on` signs it in again.");
  const devices = (await listDevices(connected.drive)).filter((one) => one.machine !== state.machine);
  const offer =
    devices.length > 0
      ? `One of: ${devices.map((one) => one.label).join(", ")}.`
      : "No other machine syncs yet: run `zclaude sync on` there first.";
  if (!wanted) throw usageError("Which machine?", offer);
  const target = machineNamed(devices, wanted);
  if (!target) throw usageError(`No machine called "${wanted}" syncs.`, offer);
  return { state, drive: connected.drive, target };
}

/**
 * One account: its sign-in in this browser, the owner check, the seal and the
 * send. Never throws: a failure is reported and the batch goes on.
 * @returns {Promise<{why?: string}>}
 */
async function signOne(drive, { index, total, record, target, from }, { env, options, editor, mint }) {
  const email = record.account?.email ?? null;
  const who = [email, record.account?.organization].filter(Boolean).join(" · ");
  if (editor) editor.say({ event: "account", name: record.name, who, index, total });
  else info(`${index + 1}/${total}  ${record.name}${who ? ` (${who})` : ""}: allow it in your browser`);
  try {
    const minted = await mint({
      hint: email,
      openUrl: editor ? () => {} : (url) => openUrl(url, { env }),
      onUrl: (url) => (editor ? editor.say({ event: "open", url }) : info(`  If no browser opened: ${cyan(url)}`)),
      done: `${record.name} is signed in for ${target.label}. Go back to ${editor ? "VS Code" : "the terminal"} for the next one.`,
    });
    checkOwner(minted.owner, record);
    const sealed = sealLogin({
      blob: minted.blob,
      machine: target.machine,
      publicKey: target.publicKey,
      profile: record.name,
      from,
      replace: Boolean(options.replace),
    });
    await sendLogin(drive, sealed);
    if (editor) editor.say({ event: "sent", name: record.name });
    else success(`  ${record.name}: sent to ${target.label}`);
    return {};
  } catch (error) {
    if (editor) editor.say({ event: "failed", name: record.name, why: error.message });
    else warn(`  ${record.name}: ${error.message}`);
    return { why: error.message };
  }
}

/** The batch's outcome: done, waiting for the machine, and failed with the command that retries each. */
function reportLogins({ target, total, installed, waiting, failed }) {
  const later = style(`(${target.label} installs them when it next syncs, within 24 h)`, "grey");
  printView({
    title: `${installed.length} of ${total} accounts signed in on ${target.label}`,
    rows: [
      installed.length > 0 ? { label: "done", value: installed.join(", ") } : null,
      waiting.length > 0 ? { label: "waiting", value: `${waiting.join(", ")} ${later}` } : null,
      ...failed.map((one) => ({
        label: "failed",
        value: `${one.name}: ${one.why}`,
        action: `zclaude sync login ${target.label} ${one.name}`,
      })),
    ],
  });
}

/** Wait for the machine to take its logins out of the vault; the names still there when time runs out. */
async function awaitPickup(drive, target, sent, { waitMs, sleep, editor }) {
  let waiting = [...sent];
  if (waiting.length === 0) return waiting;
  if (editor) editor.say({ event: "waiting", machine: target.label });
  else info(`Waiting for ${target.label} to pick them up (it checks every 30 seconds)…`);
  for (let waited = 0; waiting.length > 0 && waited < waitMs; waited += PICKUP_POLL_MS) {
    await sleep(PICKUP_POLL_MS);
    const names = new Set((await drive.list()).map((file) => file.name));
    waiting = waiting.filter((name) => names.has(loginName(target.machine, name)));
  }
  return waiting;
}

/**
 * `sync keys`: what the keys agent's LaunchAgent runs (sync/keys-agent.js).
 * In the desktop session, where the Keychain answers, it serves sync's
 * secrets to commands in an SSH session until a minute passes idle.
 */
async function cmdKeys({ env }) {
  const own = { ...env, [AGENT_FLAG]: "1" };
  await serveKeys({
    env: own,
    store: {
      read: (which) => readSecret(which, { env: own }),
      write: (which, value) => writeSecret(which, value, { env: own }),
      remove: (which) => removeSecret(which, { env: own }),
    },
  });
  return EXIT.OK;
}

/**
 * `sync watch`: what the background service runs. It is the machine of
 * sync/watch.js, and ends (exit 0) when sync is turned off, so the service
 * manager leaves it down until `sync on` starts it again.
 */
async function cmdWatch({ env }) {
  const state = await readSyncState(env);
  if (!isOn(state)) return EXIT.OK;
  const { stop, done } = startSyncWatch({ env });
  await new Promise((resolve) => {
    const finish = () => {
      process.removeListener("SIGINT", finish);
      process.removeListener("SIGTERM", finish);
      stop();
      resolve(undefined);
    };
    process.once("SIGINT", finish);
    process.once("SIGTERM", finish);
    done.then(finish).catch(() => {});
  });
  return EXIT.OK;
}

/** The vault key and Drive of a machine already syncing, or a usage error saying how to get there. */
async function inVault(env, connectImpl) {
  const connected = await connectImpl(env);
  const stored = await readSecret("vault", { env }).catch(() => null);
  if (!connected || !stored)
    throw usageError("This machine is not syncing, so it cannot approve another.", "`zclaude sync on` first.");
  return { drive: connected.drive, vaultKey: decodeKey(stored) };
}

/**
 * `sync approve [machine] [--yes]`: give a machine that asked to join the vault
 * key. The person compares the code shown here with the one on the joining
 * machine; --yes is for the editor, which has already shown the code and asked.
 */
async function cmdApprove({ env, interactive, options, args }, { connect: connectImpl }) {
  const { drive, vaultKey } = await inVault(env, connectImpl);
  const state = await readSyncState(env);
  const waiting = await pendingRequests(drive, { self: state.machine });
  const [wanted] = args;
  const request = wanted ? waiting.find((one) => one.machine === wanted || one.label === wanted) : waiting[0];
  if (!request) {
    info(wanted ? `No request from ${wanted} is waiting.` : "No machine is asking to join.");
    return EXIT.OK;
  }
  if (!wanted && waiting.length > 1) {
    warn(
      `${waiting.length} machines are asking: ${waiting.map((one) => `${one.label} (${showCode(one.code)})`).join(", ")}. Name the one to approve.`,
    );
    return EXIT.USAGE;
  }
  if (!options.yes) {
    if (!interactive) throw usageError("Approving needs a terminal to confirm the code, or --yes.");
    const choice = await confirmChoice(
      `Let "${request.label}" sync your profiles? Its screen must show ${showCode(request.code)}.`,
      [
        { name: `Yes, it shows ${showCode(request.code)}`, value: "yes" },
        { name: "No", value: "no" },
      ],
      "no",
    );
    if (choice !== "yes") return EXIT.OK;
  }
  const answer = await approve(drive, request, vaultKey);
  if (answer !== "granted") {
    const said = {
      already: `${request.label} was already approved.`,
      gone: `${request.label}'s request is gone: it was refused, or it ran out of time.`,
      changed: `${request.label} asked again with another key; run \`zclaude sync status\` and compare the new code.`,
      expired: `${request.label}'s request ran out of time (15 minutes); it can ask again.`,
    };
    warn(said[answer]);
    return EXIT.OK;
  }
  log.info("sync", "join approved", { machine: request.machine, label: request.label });
  success(`${request.label} is approved; it syncs within a few seconds.`);
  return EXIT.OK;
}

/** `sync deny <machine>`: refuse a request, so that machine stops waiting. */
async function cmdDeny({ env, args }, { connect: connectImpl }) {
  const [machine] = args;
  if (!machine) throw usageError("Which machine?", "zclaude sync deny <machine>");
  const { drive } = await inVault(env, connectImpl);
  const removed = await deny(drive, machine);
  info(removed ? `${machine}'s request was refused.` : `No request from ${machine} is waiting.`);
  return EXIT.OK;
}

/**
 * @param {{options: object, env: NodeJS.ProcessEnv}} context
 * @param {{interactive: boolean, service?: object, connect?: Function, signIn?: Function, round?: Function, obtainKey?: Function, driveOf?: Function, editor?: object | null, mint?: Function, waitMs?: number, sleep?: Function, sshJoin?: Function}} deps
 *   the defaults are the real ones; a test passes its own
 */
export function cmdSyncGroup(context, deps) {
  const [sub = "status", ...args] = context.options.args ?? [];
  if (!SUBCOMMANDS.includes(sub))
    throw usageError(`\`zclaude sync ${sub}\` is not a command.`, `One of: ${SUBCOMMANDS.join(", ")}.`);
  return HANDLERS[sub](
    { ...context, interactive: deps.interactive, args },
    {
      interactive: deps.interactive,
      service: deps.service ?? SYNC_SERVICE,
      connect: deps.connect ?? connect,
      round: deps.round ?? syncRound,
      signIn: deps.signIn ?? signIn,
      obtainKey: deps.obtainKey ?? obtainVaultKey,
      driveOf: deps.driveOf ?? ((refreshToken, env) => createDrive(createAuth(refreshToken, { env }))),
      editor: deps.editor ?? null,
      ...(deps.mint && { mint: deps.mint }),
      ...(deps.sshJoin && { sshJoin: deps.sshJoin }),
      ...(deps.waitMs !== undefined && { waitMs: deps.waitMs }),
      ...(deps.sleep && { sleep: deps.sleep }),
    },
  );
}

const HANDLERS = {
  on: cmdOn,
  status: cmdStatus,
  now: cmdNow,
  off: cmdOff,
  login: cmdLogin,
  add: cmdAdd,
  keys: cmdKeys,
  token: cmdToken,
  watch: cmdWatch,
  approve: cmdApprove,
  deny: cmdDeny,
};
