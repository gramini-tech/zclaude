// What more than one `zclaude account` command needs to say the same thing:
// the provider and sharing vocabulary, finding the profile a command names,
// and how a row of a list reads.

import { usageError } from "../../errors.js";
import { accountState, describeBinding } from "../binding.js";
import { describeNetwork, notPrimary } from "../local.js";
import { accountLabel } from "../probe.js";
import { getRegistered, isLocalServer, listRegistered, PROVIDERS } from "../registry.js";

const SHARE_CHOICES = Object.freeze({
  all: { config: true, history: true },
  both: { config: true, history: true },
  config: { config: true, history: false },
  history: { config: false, history: true },
  none: { config: false, history: false },
});

/** `--share all|config|history|none` as a pair of booleans. */
export function parseShare(value) {
  if (value === undefined) return null;
  const key = String(value).trim().toLowerCase();
  if (!Object.hasOwn(SHARE_CHOICES, key)) {
    throw usageError(`--share does not accept "${value}".`, "Use all, config, history or none.");
  }
  return { ...SHARE_CHOICES[key] };
}

export function describeShare(share) {
  const parts = [share?.config ? "config" : null, share?.history ? "history" : null].filter(Boolean);
  return parts.length > 0 ? parts.join(" + ") : "nothing";
}

/** @returns {"anthropic" | "zai" | "vllm" | null} */
export function parseProvider(value) {
  if (value === undefined) return null;
  const key = String(value).trim().toLowerCase();
  if (!PROVIDERS.includes(key)) {
    throw usageError(`--provider does not accept "${value}".`, `Use ${PROVIDERS.join(", ")}.`);
  }
  return /** @type {"anthropic" | "zai" | "vllm"} */ (key);
}

export function providerLabel(provider) {
  if (provider === "vllm") return "local model server";
  return provider === "zai" ? "Z.ai GLM Coding Plan" : "Anthropic account";
}

/**
 * The profile a command names. `what` is passed by the commands that only make
 * sense for an account (sign-in, a pinned shell): a local model server has no
 * login and no config directory, and is refused with what it is instead.
 */
export async function requireProfile(name, env, what = null) {
  if (!name) throw usageError("Which profile?", "Run `zclaude account list` to see the names.");
  const record = await getRegistered(name, env);
  if (record && what && isLocalServer(record)) throw notPrimary(record.name, what, record.equivalent);
  if (record) return record;
  const known = (await listRegistered(env)).map((profile) => profile.name);
  throw usageError(
    `There is no profile named "${name}".`,
    known.length > 0 ? `Known profiles: ${known.join(", ")}.` : "Create one with `zclaude account add`.",
  );
}

/**
 * How a profile's signed-in state reads at the end of a row.
 * @param {{signedIn: boolean | "unknown" | null, identity?: object | null, credential?: string}} probe
 * @param {object | null} [record]
 */
export function signedInText(probe, record = null) {
  if (isLocalServer(record)) return `${describeNetwork(record.network)} model server`;
  if (record?.provider === "zai") return probe.signedIn ? "z.ai coding plan" : "z.ai coding plan, no key stored";
  if (probe.signedIn === "unknown") return "unknown (keychain locked?)";
  if (!probe.signedIn) return "signed out";
  return accountLabel(probe.identity) ?? `signed in (${probe.credential})`;
}

/**
 * Which account this profile is for, and whether it is holding it.
 *
 * On every row because the answer is invisible otherwise: a drifted profile is
 * signed in, reports numbers and looks entirely healthy, and the numbers belong
 * to somebody else's plan.
 */
export function bindingSummary(record, identity) {
  const { state, bound, found } = accountState(record, identity);
  return {
    state,
    boundTo: bound ? describeBinding(bound) : null,
    signedInAs: found ? describeBinding(found) : null,
  };
}
