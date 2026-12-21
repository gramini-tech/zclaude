// What can be launched: two built-ins and the profiles you added.
//
//   - `auto` stands for "whichever account has the most room" and resolves to a
//     real profile at launch.
//   - `claude` is the default Claude Code login, launched with nothing changed.
//     zclaude never sets CLAUDE_CONFIG_DIR for it and never writes its login.
//   - every other entry is a registered profile: its own config directory, its
//     own login, Anthropic or Z.ai; or a local model server, which is listed
//     (so `zclaude ml` can say what it is) but is never launched (`primary`).

import { foldsCase } from "./profiles/paths.js";
import { accountLabel, readIdentity } from "./profiles/probe.js";
import { isLocalServer, listRegistered } from "./profiles/registry.js";
import { describeModel, describeNetwork } from "./profiles/local.js";
import { configFilePath, describeIdentity, readIdentityBlock } from "./credentials/identity.js";

/**
 * @typedef {object} Profile
 * @property {string} id
 * @property {string} label
 * @property {string} description
 * @property {boolean} zai launch through the Z.ai key and model steps
 * @property {boolean} builtin
 * @property {boolean} [meta] stands for an account chosen at launch, not a fixed one
 * @property {string} [configDir] CLAUDE_CONFIG_DIR for a registered profile
 * @property {"anthropic" | "zai" | "vllm"} [provider]
 * @property {boolean} [primary] false for a profile no session can run on: a local model server
 * @property {string} [equivalent] for a local model server, the Claude class it stands in for
 * @property {string} [sharing]
 * @property {{config: boolean, history: boolean}} [share]
 */

/** @type {readonly Profile[]} */
export const BUILTIN_PROFILES = Object.freeze([
  Object.freeze({
    id: "auto",
    label: "Auto",
    description: "the Anthropic profile with the most room left",
    zai: false,
    builtin: true,
    meta: true,
  }),
  Object.freeze({
    id: "claude",
    label: "Claude Code",
    description: "your default login, unchanged",
    zai: false,
    builtin: true,
  }),
]);

/**
 * A registered profile as a menu entry. The account is read from the profile's
 * own config file, a plain file read: picking from the menu must never wait on
 * the Keychain or prompt for access. A Z.ai profile is a key, not an account,
 * so whatever Anthropic login its directory happens to hold is not shown.
 */
async function fromRecord(record) {
  if (isLocalServer(record)) {
    return {
      id: record.name,
      label: record.label || record.name,
      description: `${describeNetwork(record.network)} model server · ${describeModel(record.model, record.equivalent)}`,
      sharing: "shares nothing",
      zai: false,
      builtin: false,
      primary: false,
      provider: record.provider,
      equivalent: record.equivalent,
    };
  }
  const shared = [record.share.config ? "config" : null, record.share.history ? "history" : null].filter(Boolean);
  const zai = record.provider === "zai";
  const account = zai ? null : accountLabel(await readIdentity(record.dir));
  return {
    id: record.name,
    label: record.label || record.name,
    description: account ?? (zai ? "Z.ai GLM Coding Plan" : "Anthropic account, not signed in"),
    sharing: shared.length > 0 ? `shares ${shared.join(" and ")}` : "shares nothing",
    zai,
    builtin: false,
    configDir: record.dir,
    provider: record.provider,
    share: record.share,
  };
}

/** The default login's row says which account it is, read from its identity block. */
async function describeBuiltin(profile, env) {
  if (profile.id !== "claude") return profile;
  const identity = describeIdentity(await readIdentityBlock(configFilePath(env)));
  const account = accountLabel(identity);
  return account ? { ...profile, description: `${account} (your default login)` } : profile;
}

/** @returns {Promise<Profile[]>} */
export async function listProfiles(env = process.env) {
  const builtins = await Promise.all(BUILTIN_PROFILES.map((profile) => describeBuiltin(profile, env)));
  const registered = await Promise.all((await listRegistered(env)).map((record) => fromRecord(record)));
  return [...builtins, ...registered];
}

/**
 * Find a profile by the name someone typed. Case is folded on filesystems that
 * fold it, because that is how the name was stored when the profile was made.
 * @param {Profile[]} profiles
 */
export function findProfile(profiles, id, platform = process.platform) {
  if (!id) return null;
  const exact = profiles.find((profile) => profile.id === id);
  if (exact || !foldsCase(platform)) return exact ?? null;
  const wanted = id.toLowerCase();
  return profiles.find((profile) => profile.id.toLowerCase() === wanted) ?? null;
}

/**
 * `zclaude work` means `zclaude --account work`. Only an exact name that
 * exists is taken, so claude's own arguments keep passing straight through;
 * profile names cannot be one of claude's commands, so nothing is ambiguous.
 * @param {string[]} args
 * @param {Profile[]} profiles
 */
export function takeProfileArgument(args, profiles, platform = process.platform) {
  const [first, ...rest] = args;
  if (!first || first.startsWith("-")) return { profile: null, args };
  const found = findProfile(profiles, first, platform);
  if (!found) return { profile: null, args };
  // `zclaude work -- --help`: the separator has done its job once the name is
  // taken, and claude would treat it as an argument of its own.
  return { profile: found.id, args: rest[0] === "--" ? rest.slice(1) : rest };
}

export async function getProfile(id, env = process.env) {
  const profiles = await listProfiles(env);
  return findProfile(profiles, id);
}
