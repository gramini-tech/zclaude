// Signing a Z.ai profile in, and finding its key at launch.
//
// Z.ai does not document a CLI login. Its desktop app uses a standard OAuth
// authorization-code flow against chat.z.ai with a public client id; zclaude
// does the same, mints a coding-plan key on the account, checks it against the
// models endpoint and stores it under the profile. `--api-key` takes a pasted
// key instead, and ZAI_API_KEY supplies one where there is no terminal.

import { openUrl } from "./browser.js";
import { receiveCallback } from "./callback/index.js";
import { CONSOLE_KEYS_URL, loginTimeoutMs, zaiConfig } from "./config.js";
import {
  authError,
  EXIT,
  InterruptedError,
  isInterrupt,
  keyRejectedError,
  usageError,
  ZclaudeError,
} from "./errors.js";
import { buildAuthorizeUrl, exchangeCode, generateState, parseCallback } from "./oauth.js";
import { mintApiKey } from "./provision.js";
import { registerSecret } from "./redact.js";
import { deleteCredential, explicitZaiKey, loadCredential, saveCredential } from "./store.js";
import { debug, error as logError, info, mask, success, warn } from "./ui/log.js";
import { confirmChoice, promptApiKey } from "./ui/wizard.js";
import { checkKey } from "./zai.js";

function httpDetail(check) {
  return `HTTP ${check.httpStatus}${check.detail ? `: ${check.detail}` : ""}`;
}

function warnOnCheck(check, { fresh }) {
  if (check.status === "throttled") warn("The key works but the plan quota is currently exhausted.");
  else if (check.status === "inconclusive")
    warn(`Could not ${fresh ? "fully validate the new" : "validate the"} key (HTTP ${check.httpStatus}); continuing.`);
}

async function persist(credential, { env, profile }) {
  const { location } = await saveCredential(credential, { env, profile });
  return location;
}

async function oauthLogin({ options, env, config, interactive, profile }) {
  const state = generateState();
  const url = buildAuthorizeUrl(state, config);
  info("Sign in to Z.ai in your browser to authorize zclaude.");
  process.stderr.write(`\n  ${url}\n\n`);

  const received = await receiveCallback({
    timeoutMs: loginTimeoutMs(env),
    allowNative: !options.paste,
    allowPaste: true,
    env,
    interactive,
    onReady: async ({ native }) => {
      if (native) info("Waiting for the browser to hand the authorization back (or paste the zcode:// URL below).");
      else info("After approving, the browser will try to open a zcode:// URL. Copy that URL and paste it below.");
      if (options.noBrowser) return;
      const result = await openUrl(url, { env });
      if (!result.opened)
        warn(`Could not open a browser automatically (${result.reason}). Open the URL above by hand.`);
    },
  });
  debug(`Authorization received via ${received.from}`);
  const { code } = parseCallback(received.value, state);

  info("Exchanging the authorization code");
  const token = await exchangeCode({ code, state }, config);
  registerSecret(token.accessToken);
  const minted = await mintApiKey(token.accessToken, config, { onProgress: (step) => debug(step) });
  const check = await checkKey(minted.apiKey, config);
  if (check.status === "rejected") {
    throw authError(
      `Z.ai issued a key, but the coding-plan API rejected it (${httpDetail(check)}).`,
      "Make sure a GLM Coding Plan subscription is active on this account at https://z.ai, then run `zclaude account login` again.",
    );
  }
  warnOnCheck(check, { fresh: true });

  const credential = {
    apiKey: minted.apiKey,
    email: token.email,
    userId: token.userId,
    keyName: minted.keyName,
    source: "oauth",
  };
  const location = await persist(credential, { env, profile });
  const who = token.email ? ` as ${token.email}` : "";
  success(
    `Signed in${who}. Key "${minted.keyName}" ${minted.created ? "created" : "reused"} and stored in ${location}.`,
  );
  return { ...credential, location, check };
}

async function manualKeyLogin({ env, config, profile }) {
  const apiKey = await promptApiKey();
  registerSecret(apiKey);
  const check = await checkKey(apiKey, config);
  if (check.status === "rejected") {
    throw keyRejectedError(
      `Z.ai rejected that key (${httpDetail(check)}).`,
      `Copy a coding-plan key from ${CONSOLE_KEYS_URL} and try again.`,
    );
  }
  warnOnCheck(check, { fresh: true });
  const credential = { apiKey, email: "", userId: "", keyName: "", source: "manual" };
  const location = await persist(credential, { env, profile });
  success(`Key ${mask(apiKey)} stored in ${location}.`);
  return { ...credential, location, check };
}

const MAX_LOGIN_ATTEMPTS = 3;

async function loginWithRetries(context) {
  for (let attempt = 1; ; attempt += 1) {
    try {
      return await oauthLogin(context);
    } catch (error) {
      const retryable = error instanceof ZclaudeError && error.exitCode === EXIT.AUTH && !isInterrupt(error);
      if (!retryable || !context.interactive) throw error;
      logError(error.message);
      if (error.hint) warn(error.hint);
      if (attempt >= MAX_LOGIN_ATTEMPTS) throw error;
      const next = await confirmChoice(
        "Sign-in did not complete. What next?",
        [
          { name: "Try the browser sign-in again", value: "retry" },
          { name: "Paste a Z.ai API key instead", value: "apikey" },
          { name: "Quit", value: "quit" },
        ],
        "retry",
      );
      if (next === "quit") throw new InterruptedError("Login cancelled.");
      if (next === "apikey") return manualKeyLogin(context);
    }
  }
}

/**
 * Sign a Z.ai profile in: a pasted key with `--api-key`, ZAI_API_KEY when there
 * is no terminal, and the browser flow otherwise.
 * @param {{env: NodeJS.ProcessEnv, options: object, profile: string, interactive: boolean}} context
 */
export function zaiSignIn({ env, options, profile, interactive }) {
  const config = zaiConfig(env);
  const context = { options, env, config, interactive, profile };
  const explicit = explicitZaiKey(env);
  if (explicit && (!interactive || !options.apiKey)) return storeGivenKey(explicit, context);
  if (!interactive) {
    throw usageError(
      "Signing in to Z.ai needs a terminal, or a key in ZAI_API_KEY.",
      `Example: ZAI_API_KEY=... zclaude account login ${profile}`,
    );
  }
  return options.apiKey ? manualKeyLogin(context) : loginWithRetries(context);
}

/** A key handed in through ZAI_API_KEY, checked and stored like a pasted one. */
async function storeGivenKey(apiKey, { env, config, profile }) {
  registerSecret(apiKey);
  const check = await checkKey(apiKey, config);
  if (check.status === "rejected") {
    throw keyRejectedError(
      `Z.ai rejected ZAI_API_KEY (${httpDetail(check)}).`,
      `Check the key at ${CONSOLE_KEYS_URL}.`,
    );
  }
  warnOnCheck(check, { fresh: true });
  const credential = { apiKey, email: "", userId: "", keyName: "", source: "manual" };
  const location = await persist(credential, { env, profile });
  success(`Key ${mask(apiKey)} from ZAI_API_KEY stored in ${location} for "${profile}".`);
  return { ...credential, location, check };
}

/**
 * The key a Z.ai profile launches with, checked against the coding-plan API.
 * A rejected key is forgotten and, with a terminal, replaced by signing in
 * again. Network trouble is not a reason to refuse: Claude Code reports API
 * errors itself.
 * @param {{options: object, env: NodeJS.ProcessEnv, interactive: boolean, profile: string}} context
 * @returns {Promise<{apiKey: string, source: string, check: object | null}>}
 */
export async function resolveZaiKey({ options, env, interactive, profile }) {
  const config = zaiConfig(env);
  const loginContext = { options, env, config, interactive, profile };
  const stored = await loadCredential({ env, profile });
  if (!stored) {
    if (!interactive)
      throw authError(
        `Profile "${profile}" has no Z.ai key stored.`,
        `Run \`zclaude account login ${profile}\` first.`,
      );
    info(`"${profile}" has no Z.ai key yet. Signing in.`);
    return loginWithRetries(loginContext);
  }
  registerSecret(stored.apiKey);
  let check;
  try {
    check = await checkKey(stored.apiKey, config);
  } catch (error) {
    if (error?.exitCode !== EXIT.NETWORK) throw error;
    warn(`${error.message}. Skipping key validation; claude will report API errors itself.`);
    return { ...stored, check: null };
  }
  if (check.status === "rejected") {
    warn(`The stored Z.ai key for "${profile}" was rejected (${httpDetail(check)}).`);
    await deleteCredential({ env, profile });
    if (!interactive)
      throw authError(`The Z.ai key for "${profile}" was rejected.`, `Run \`zclaude account login ${profile}\`.`);
    return loginWithRetries(loginContext);
  }
  if (check.status === "throttled")
    warn("Your Z.ai plan quota is exhausted right now; claude will get rate-limit errors until it resets.");
  else if (check.status === "inconclusive")
    warn(`Could not validate the key (HTTP ${check.httpStatus}); continuing anyway.`);
  return { ...stored, check };
}
