// `zclaude account list` and `account show`: every profile with what one read
// of each says about its login, and the default login as the first row.
//
// A Z.ai profile is a key, not an account: an Anthropic login its directory
// happens to hold is never used by it, so it is not reported as its identity.

import { requireClaude } from "../../claude.js";
import {
  accountKey,
  configFilePath,
  describeIdentity,
  readIdentityBlock,
  sameAccountGroups,
} from "../../credentials/identity.js";
import { EXIT } from "../../errors.js";
import { log } from "../../logger.js";
import { defaultLoginRecord, signInHint, usageForAll, usageKeyOf } from "../../usage/index.js";
import { info, mask, paint } from "../../ui/log.js";
import { readState, writeState } from "../../store.js";
import { describeModel } from "../local.js";
import { defaultLoginDir } from "../launch.js";
import { claudeCredentialService } from "../keychain-name.js";
import { detachedShares } from "../share.js";
import { isLocalServer, listRegistered } from "../registry.js";
import { accountLabel, authStatus, probeProfile, readLogin } from "../probe.js";
import { bindingSummary, describeShare, providerLabel, requireProfile, signedInText } from "./shared.js";
import { showLocal } from "./local.js";

/** Every registered profile with one read of its login (profiles/probe.js). */
export async function probeRows(records) {
  const probes = await Promise.all(records.map((record) => probeProfile(record)));
  return records.map((record, index) => ({ record, probe: probes[index] }));
}

async function profileRows(env) {
  return probeRows(await listRegistered(env));
}

/** The identity block of the default login's own config file (configFilePath). */
async function defaultIdentity(env) {
  return describeIdentity(await readIdentityBlock(configFilePath(env)).catch(() => null));
}

/**
 * Which names are one account, the default login included: it can be signed
 * in to the same account as a profile, and then the two rows are one quota.
 *
 * Carried on every row because two profiles on one account report one quota,
 * so their numbers match exactly and the rows read as a bug in the numbers
 * rather than as what they are.
 * @param {Array<{record: object, probe: object}>} rows
 * @param {object | null} [fallback] the default login's identity
 * @returns {Map<string, string[]>}
 */
function sharedAccounts(rows, fallback = null) {
  const byName = new Map();
  const accounts = [
    {
      name: "claude",
      accountUuid: fallback?.accountUuid ?? null,
      organizationUuid: fallback?.organizationUuid ?? null,
    },
    ...rows.map(({ record, probe }) => ({ name: record.name, ...probe.identity })),
  ];
  for (const names of sameAccountGroups(accounts)) {
    for (const name of names)
      byName.set(
        name,
        names.filter((other) => other !== name),
      );
  }
  return byName;
}

/** What the usage layer needs to look a row up: none of the probe is read again. */
function usageRecordOf(record, probe) {
  return {
    name: record.name,
    provider: record.provider,
    dir: record.dir,
    probe: { identity: probe.identity, credential: probe.credential, secret: probe.secret, key: probe.key },
  };
}

/** One line per profile, for `account list --json` and for `zclaude self info`. */
async function summariesFrom(rows, shared) {
  const summaries = await Promise.all(
    rows.map(async ({ record, probe }) => ({
      name: record.name,
      provider: record.provider,
      dir: record.dir,
      share: record.share,
      signedIn: probe.signedIn,
      identity: probe.identity,
      accountKey: await usageKeyOf(usageRecordOf(record, probe)),
      credential: probe.credential,
    })),
  );
  return summaries.map((summary, index) => {
    const { record, probe } = rows[index];
    return {
      ...summary,
      account: signedInText(probe, record),
      sameAccountAs: shared.get(record.name) ?? [],
      binding: bindingSummary(record, probe.identity),
      ...(isLocalServer(record) && {
        primary: false,
        url: record.url,
        network: record.network,
        local: record.network !== "internet",
        model: record.model,
        equivalent: record.equivalent,
      }),
    };
  });
}

/** Every profile's summary line; each profile is read once. */
export async function profileSummaries(env) {
  const rows = await profileRows(env);
  const shared = sharedAccounts(rows, await defaultIdentity(env));
  return summariesFrom(rows, shared);
}

/**
 * The default login as a row of its own: the login plain `claude` and the
 * editor use, which zclaude reads and never changes. Listed first, so every
 * account on the machine is in one place. One read of its credential says
 * whether it is signed in, where the login lives, and holds the token for
 * the usage lookup.
 * @returns {Promise<{row: object, usage: object}>}
 */
async function defaultLoginRow(env, options = {}) {
  const { platform = process.platform, security } = options;
  const record = defaultLoginRecord(env);
  const [identity, login] = await Promise.all([
    defaultIdentity(env),
    readLogin(record.dir, { platform, env, service: record.credentialService, ...(security && { security }) }),
  ]);
  /** @type {boolean | "unknown"} */
  const signedIn = login.where === "unknown" ? "unknown" : login.where !== "none";
  const label = accountLabel(identity);
  const changed = await noticeDefaultLogin(accountKey(identity), label, env);
  const usage = { ...record, probe: { identity, credential: login.where, secret: login.secret } };
  return {
    usage,
    row: {
      name: "claude",
      builtin: true,
      provider: "anthropic",
      dir: defaultLoginDir(env),
      signedIn,
      identity,
      accountKey: await usageKeyOf(usage),
      account: label ?? (signedIn === true ? "signed in" : "not signed in"),
      since: changed.since,
      previous: changed.previous,
    },
  };
}

/**
 * The default login is the one slot zclaude does not own: `claude /login`,
 * the editor's sign-in, anything at all can put another account in it. So the
 * account it held is remembered, and a change is noticed and said, with when.
 * Every number about the slot is already filed by account (usage/index.js),
 * so nothing measured before the change is credited to the account after it;
 * this is what lets a person see that it happened.
 * @returns {Promise<{since: string | null, previous: string | null}>}
 */
async function noticeDefaultLogin(key, label, env) {
  const state = await readState(env).catch(() => ({}));
  const seen = state.defaultLogin && typeof state.defaultLogin === "object" ? state.defaultLogin : null;
  if (seen?.key === key) return { since: seen.since ?? null, previous: seen.previous ?? null };
  const now = new Date().toISOString();
  const previous = seen ? (seen.label ?? "signed out") : null;
  const next = { key, label: label ?? null, since: seen ? now : null, previous };
  await writeState({ defaultLogin: next }, env).catch((error) => log.debug("profile", "state not saved", { error }));
  if (seen) log.warn("profile", "the default login changed outside zclaude", { from: previous, to: label });
  return { since: next.since, previous };
}

/** What a usage lookup costs a row. A server of your own has no plan and no windows: nothing to look up. */
const lookups = (rows) =>
  rows.filter(({ record }) => !isLocalServer(record)).map(({ record, probe }) => usageRecordOf(record, probe));

/** What a listing row says after the account: sharing, the default login, or a local server's model. */
function rowTail(one, local) {
  if (local) return `load balancing only · ${describeModel(one.row.record.model, one.row.record.equivalent)}`;
  return one.share ? `shares ${describeShare(one.share)}` : "your default login, never changed by zclaude";
}

export async function cmdList({ env, options, platform = process.platform }) {
  const [rows, builtin] = await Promise.all([profileRows(env), defaultLoginRow(env, { platform })]);
  // Usage costs a network call per profile, so it happens only when asked for.
  const usage = options.usage
    ? await usageForAll([builtin.usage, ...lookups(rows)], { env, force: Boolean(options.force) })
    : null;
  const shared = sharedAccounts(rows, builtin.row.identity);
  if (options.json) {
    const summaries = [
      { ...builtin.row, sameAccountAs: shared.get("claude") ?? [] },
      ...(await summariesFrom(rows, shared)),
    ];
    const payload = usage ? summaries.map((row) => ({ ...row, usage: usage[row.name] ?? null })) : summaries;
    process.stdout.write(`${JSON.stringify(payload, null, 2)}\n`);
    return EXIT.OK;
  }
  if (usage) return printUsageTable({ env, rows, builtin, usage, shared });
  return printAccountList({ rows, builtin, shared });
}

/** `zclaude account list`: every account with its provider, its login and what it shares. */
function printAccountList({ rows, builtin, shared }) {
  // Columns are sized from the content: an account is an email plus its
  // organization, which is how two profiles on one login stay distinguishable,
  // and that is wider than any fixed guess.
  const printed = [
    { name: "claude", provider: "default", account: builtin.row.account, share: null, row: null },
    ...rows.map(({ record, probe }) => ({
      name: record.name,
      provider: record.provider,
      account: signedInText(probe, record),
      share: record.share,
      row: { record, probe },
    })),
  ];
  const width = Math.max(...printed.map((one) => one.name.length), 4);
  const accountWidth = Math.max(...printed.map((one) => one.account.length), 12);
  const grey = (text) => paint(text, "grey", process.stdout);
  const indent = " ".repeat(width + 2);
  for (const one of printed) {
    const local = isLocalServer(one.row?.record);
    const tail = rowTail(one, local);
    process.stdout.write(
      `${one.name.padEnd(width)}  ${one.provider.padEnd(9)} ${one.account.padEnd(accountWidth)}  ${grey(tail)}\n`,
    );
    // Two profiles on one account report one quota, so their rows carry the
    // same numbers. Said here, that is a fact; left unsaid it reads as a bug.
    const twin = shared.get(one.name) ?? [];
    if (!one.row && builtin.row.previous)
      process.stdout.write(
        `${indent}${grey(`signed in outside zclaude ${builtin.row.since ? `at ${builtin.row.since}` : ""}; was ${builtin.row.previous}`)}\n`,
      );
    if (twin.length > 0) {
      process.stdout.write(
        `${indent}${grey(`the same account as ${twin.join(", ")}, so both rows report one quota`)}\n`,
      );
    }
    const binding = one.row ? bindingSummary(one.row.record, one.row.probe.identity) : null;
    if (binding?.state === "drifted") {
      process.stdout.write(
        `${indent}${grey(`signed in to the wrong account: this profile is for ${binding.boundTo}`)}\n`,
      );
    }
  }
  if (rows.length === 0) info("No profiles yet. `zclaude account add` makes one.");
  return EXIT.OK;
}

/**
 * `zclaude usage`: one table, a row per account, each window a coloured gauge
 * with its number and when it resets; the account new sessions start on is
 * ticked. A profile on the same account as an earlier row says so instead of
 * repeating its numbers. Model servers are listed under it, and what needs
 * doing (an expired login, a profile on the wrong account) comes last, each
 * with its command.
 */
async function printUsageTable({ env, rows, builtin, usage, shared }) {
  const [{ readAccounts }, { liveSessions, byProfile }, { layout }, { printView, style, severityStyle }] =
    await Promise.all([
      import("../../active.js"),
      import("../../sessions/index.js"),
      import("../../usage/table.js"),
      import("../../ui/panel.js"),
    ]);
  const [accounts, sessions] = await Promise.all([
    readAccounts(env),
    liveSessions({ env, reap: false, activity: false }).catch(() => []),
  ]);
  const busy = byProfile(sessions);
  const named = [{ name: "claude", record: null }, ...rows.map(({ record }) => ({ name: record.name, record }))];
  const plans = named.filter((one) => !isLocalServer(one.record));
  const helpers = named.filter((one) => isLocalServer(one.record));
  const table = layout(
    plans.map((one) => ({ name: one.name, usage: usage[one.name], busy: busy.get(one.name) })),
    {
      columns: process.stdout.columns || 100,
      heading: "account",
      colour: (gauge, pct) => style(gauge, severityStyle(pct)),
    },
  );
  // Two names for one account would repeat the same numbers. The account new
  // sessions start on keeps them; otherwise the first name does, and every
  // other name says whose they are.
  const ownerOf = (one) => {
    const group = new Set([one.name, ...(shared.get(one.name) ?? [])]);
    if (group.has(accounts.active)) return accounts.active;
    return plans.find((plan) => group.has(plan.name))?.name ?? one.name;
  };
  const lines = plans.map((one, index) => {
    const mark = one.name === accounts.active ? style("✓ ", "green") : "  ";
    const owner = ownerOf(one);
    if (owner !== one.name)
      return `${mark}${one.name.padEnd(table.width)}  ${style(`same account as ${owner}`, "grey")}`;
    return `${mark}${table.rows[index]}`;
  });
  const helperLines = helpers.map(
    (one) => `  ${one.name.padEnd(table.width)}  ${style("your own model server: a helper, no limits", "grey")}`,
  );
  const notes = [];
  for (const one of plans) {
    const hint = signInHint(usage[one.name], one.record ? one.name : { id: one.name, builtin: true });
    if (hint) notes.push(`${one.name}: ${hint.why}   ${style(`→ ${hint.how}`, "grey")}`);
    const binding = one.record
      ? bindingSummary(one.record, rows.find((row) => row.record === one.record)?.probe.identity)
      : null;
    if (binding?.state === "drifted")
      notes.push(`${one.name} is signed in to the wrong account (it is for ${binding.boundTo})`);
  }
  if (builtin.row.previous)
    notes.push(`your default login was signed in outside zclaude; it was ${builtin.row.previous}`);
  process.stdout.write(`  ${style(table.header, "grey")}\n${[...lines, ...helperLines].join("\n")}\n`);
  printView({
    notes,
    hint: "Switch: `zclaude use <account>` · accounts: `zclaude account list` · refresh: `zclaude usage --force`",
  });
  return EXIT.OK;
}

// --------------------------------------------------------------------- show

/** Where an Anthropic profile's login lives, and whose it is. */
function anthropicLoginLines(probe, payload, { label, grey }) {
  return [
    `${label("credential")}${probe.credential} ${grey(`(service ${payload.credentialService})`)}`,
    probe.identity?.email
      ? `${label("signed in as")}${probe.identity.email}`
      : `${label("signed in")}${signedInText(probe)}`,
  ];
}

/** What `claude auth status` says about an Anthropic profile, or null. */
function anthropicAuth(record, bin, env) {
  return bin && record.provider === "anthropic" ? authStatus(record.dir, { bin, env }) : Promise.resolve(null);
}

function claudeOrNull(env) {
  try {
    return requireClaude({ env });
  } catch {
    return null;
  }
}

export async function cmdShow({ args, env, options }) {
  const record = await requireProfile(args[0], env);
  if (isLocalServer(record)) return showLocal(record, options);
  const probe = await probeProfile(record);
  const detached = await detachedShares({ configDir: record.dir, share: record.share });
  const zai = record.provider === "zai" ? probe.key : null;
  const bin = claudeOrNull(env);
  const auth = await anthropicAuth(record, bin, env);
  const payload = {
    name: record.name,
    provider: record.provider,
    dir: record.dir,
    share: record.share,
    createdAt: record.createdAt ?? null,
    credentialService: claudeCredentialService(record.dir),
    credential: probe.credential,
    identity: probe.identity,
    binding: bindingSummary(record, probe.identity),
    detachedShares: detached,
    zaiKey: zai ? { source: zai.source, key: mask(zai.apiKey), email: zai.email || null } : null,
    authStatus: auth,
  };
  if (options.json) {
    process.stdout.write(`${JSON.stringify(payload, null, 2)}\n`);
    return EXIT.OK;
  }
  const grey = (text) => paint(text, "grey", process.stdout);
  const label = (text) => grey(text.padEnd(16));
  const lines = [
    `${label("profile")}${record.name}`,
    `${label("provider")}${providerLabel(record.provider)}`,
    `${label("config dir")}${record.dir}`,
    `${label("shares")}${describeShare(record.share)}`,
    ...(record.provider === "anthropic" ? anthropicLoginLines(probe, payload, { label, grey }) : []),
    probe.identity?.organization ? `${label("organization")}${probe.identity.organization}` : null,
    payload.binding.boundTo ? `${label("is for")}${payload.binding.boundTo}` : null,
    payload.binding.state === "drifted"
      ? `${label("")}${grey(`signed in to the wrong account; \`zclaude account login ${record.name}\` or \`… rebind ${record.name}\``)}`
      : null,
    zai ? `${label("z.ai key")}${zai.source} ${mask(zai.apiKey)}${zai.email ? ` · ${zai.email}` : ""}` : null,
    detached.length > 0
      ? `${label("detached")}${detached.join(", ")} ${grey("(no longer shared; run `zclaude account check --fix`)")}`
      : null,
    auth
      ? `${label("claude auth")}${auth.loggedIn ? `${auth.email ?? "signed in"}${auth.subscriptionType ? ` (${auth.subscriptionType})` : ""}` : "signed out"}`
      : null,
  ];
  process.stdout.write(`${lines.filter(Boolean).join("\n")}\n`);
  return EXIT.OK;
}
