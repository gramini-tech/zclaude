// `zclaude router`: the route table, and the process that serves it.
//
// One router for the machine (router/daemon.js), which every session started
// through zclaude talks to: `zclaude <profile>`, a plain `claude` through the
// shim, every editor panel through the wrapper. Sessions never depend on a
// router being up: one that is not answering leaves a launch unrouted. After
// `router off` it goes on serving the sessions still pointed at it and exits
// by itself once nothing has for ten minutes.
//
// What it does: the main agent stays on each session's own account (sticky)
// or is spread across all your accounts by the room each has (balanced), and
// sonnet- and haiku-class work goes to the alternates first, your own model
// servers and then Z.ai, falling back to Anthropic.

import { execFile } from "node:child_process";

import { listAllModels, resolveModel } from "./router/catalogue.js";
import {
  ROUTE_CLASSES,
  initRouterConfig,
  loadRouterConfig,
  routerConfigPath,
  writeRouterConfig,
} from "./router/config.js";
import { ensureRouter, probe, readRouterState, routerUrl } from "./router/state.js";
import { installDaemon } from "./router/daemon.js";
import { candidatesFor, validateRouteTable } from "./router/table.js";
import { readLedgerFile } from "./router/ledger-file.js";
import { readServing } from "./router/serving.js";
import { formatSummary, summarise } from "./router/report.js";
import { EXIT, InterruptedError, usageError } from "./errors.js";
import { log, logsDir } from "./logger.js";
import { listRegistered } from "./profiles/registry.js";
import { AUTO_ACCOUNT, DEFAULT_ACCOUNT, readAccounts, setActive } from "./active.js";
import { readSessions } from "./sessions/store.js";
import { inventory } from "./accounts/inventory.js";
import { pick } from "./accounts/rank.js";
import { describeModel, describeNetwork } from "./profiles/local.js";
import { info, paint, success, warn } from "./ui/log.js";
import { confirmChoice } from "./ui/wizard.js";
import { printView, style } from "./ui/panel.js";

const grey = (text) => paint(text, "grey", process.stdout);

/** How a target reads in a chain, short enough to fit several on a line. */
function describeTarget(target, anthropic = "sticky") {
  if (target.kind === "zai") return `zai:${target.model}`;
  if (target.kind === "session") return anthropic === "balanced" ? "your accounts (balanced)" : "own login";
  if (target.kind === "alternates") return "alternates";
  return target.profile === "auto" ? "auto" : target.profile;
}

/** Ask a running router for what it has been doing. Null when there is none. */
async function askRouter(env, path, { fetchImpl = fetch } = {}) {
  const state = await readRouterState(env);
  if (!state) return null;
  try {
    const response = await fetchImpl(`${routerUrl(state)}${path}`, {
      headers: { authorization: `Bearer ${state.token}` },
      signal: AbortSignal.timeout(3000),
    });
    return { state, body: response.ok ? /** @type {any} */ (await response.json()) : null };
  } catch {
    return { state, body: null };
  }
}

// ------------------------------------------------------------------- status

/**
 * The alternates as they stand now: each endpoint (asked whether it answers)
 * and each Z.ai profile.
 */
async function alternatesNow(config, env, { fetchImpl = fetch } = {}) {
  const registered = await listRegistered(env);
  // Probed at once, so a status with several servers down waits one timeout,
  // not one per server.
  const out = await Promise.all(
    registered
      .filter((record) => record.provider === "vllm")
      .map(async (record) => ({
        name: record.name,
        kind: "local",
        up: await fetchImpl(`${record.url}/v1/models`, { signal: AbortSignal.timeout(2500) })
          .then((response) => response.ok)
          .catch(() => false),
        detail: `${describeNetwork(record.network)} at ${record.url}: ${describeModel(record.model, record.equivalent)} and below`,
      })),
  );
  for (const record of registered) {
    if (record.provider === "zai")
      out.push({
        name: `glm.${record.name}`,
        kind: "zai",
        up: null,
        detail: "Z.ai GLM: latest for sonnet, latest:fast for haiku",
      });
  }
  return out;
}

async function cmdStatus({ env, options }) {
  const [{ config, path, exists, warnings }, state] = await Promise.all([
    loadRouterConfig({ env }),
    readRouterState(env),
  ]);
  const health = state ? await probe(routerUrl(state)) : null;

  const table = Object.fromEntries(
    ROUTE_CLASSES.map((klass) => {
      const { targets, pinned, detail } = candidatesFor(config, klass);
      return [klass, { to: targets.map((one) => describeTarget(one, config.anthropic)), pinned, detail }];
    }),
  );

  const [alternates, serving, entries] = await Promise.all([
    alternatesNow(config, env),
    readServing({ env }),
    readLedgerFile({ env, limit: Number.MAX_SAFE_INTEGER }).catch(() => []),
  ]);
  const moves = crossOrgMoves(entries);
  if (options.json) {
    const running = state ? { pid: state.pid, port: state.port, live: Boolean(health), health } : null;
    const summary = {
      enabled: config.enabled,
      anthropic: config.anthropic,
      // The consent text, for a front end that asks before `router on --yes`.
      risk: { sticky: PASSTHROUGH_RISK, balanced: ROUTER_RISK },
      config: { path, exists, warnings },
      running,
      alternates,
      // Which account each session's requests are on now, and which alternate
      // answered each class last (router/serving.js).
      serving,
      moves,
      targets: config.targets,
      routes: table,
    };
    process.stdout.write(`${JSON.stringify(summary, null, 2)}\n`);
    return EXIT.OK;
  }

  printView(statusView({ config, path, exists, warnings, state, health, alternates, serving, table, moves }));
  return EXIT.OK;
}

/**
 * Sessions moved to an account in another organization than their own (the
 * move watch, router/moves.js), from the ledger's `moved` rows: how many moves
 * worked and failed, and the last one, so the first real move is visible here.
 */
export function crossOrgMoves(entries) {
  const moved = entries.filter((one) => one.moved);
  const failed = moved.filter((one) => !(one.status >= 200 && one.status < 300));
  const last = moved.at(-1) ?? null;
  return { worked: moved.length - failed.length, failed: failed.length, last };
}

/** The status line for moves across organizations, once there has been one. */
function movesLine(moves) {
  if (!moves?.last) return [];
  const when = new Date(moves.last.at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const ok = moves.last.status >= 200 && moves.last.status < 300;
  const result = ok ? "worked" : style(`failed (${moves.last.status})`, "red");
  const tally = `${moves.worked} worked${moves.failed > 0 ? `, ${style(`${moves.failed} failed`, "red")}` : ""}`;
  return [
    {
      label: "cross-org",
      value: `${tally} ${grey(`· last ${when}: ${moves.last.session} → ${moves.last.account}`)} ${result}`,
    },
  ];
}

/**
 * `router status` as a view: on or off and the mode as the title, then the
 * helpers, what answered lately, where each class goes, and the router
 * itself, each with the command that changes it.
 */
function statusView({ config, path, exists, warnings, state, health, alternates, serving, table, moves = null }) {
  const mode =
    config.anthropic === "balanced"
      ? "every request on the account with the most room"
      : "each session keeps its own login until its account is full";
  const helpers = alternates.map((one) => ({
    label: "helper",
    value: `${one.name}  ${grey(one.detail)}${one.up === false ? `  ${style("unreachable", "red")}` : ""}`,
  }));
  if (helpers.length === 0)
    helpers.push({
      label: "helper",
      value: grey("none yet"),
      action: "zclaude account add <name> --provider vllm --url <url>",
    });
  // Classes that go the same way share a line: "fable, opus, unknown → own login".
  const chains = new Map();
  for (const klass of ROUTE_CLASSES) {
    const chain = table[klass].to.join(" then ") || "nowhere";
    chains.set(chain, [...(chains.get(chain) ?? []), klass]);
  }
  const routes = [...chains].map(([chain, classes], index) => ({
    label: index === 0 ? "routes" : "",
    value: `${classes.join(", ")} ${grey("→")} ${chain}`,
  }));
  // Shown whether routing is on or not: after `router off` it still serves the sessions on it.
  const recent = servingLines(serving).map((line, index) => ({ label: index === 0 ? "lately" : "", value: line }));
  let running = { label: "process", value: grey("not running; the next routed launch starts it") };
  if (state && health)
    running = {
      label: "process",
      value: `${routerUrl(state)} ${grey(`· pid ${state.pid} · ${health.served} served`)}`,
    };
  else if (state)
    running = { label: "process", value: style(`recorded at ${routerUrl(state)} but not answering`, "red") };
  return {
    title: config.enabled ? `Router on · ${config.anthropic}` : "Router off",
    rows: [
      config.enabled
        ? { label: "mode", value: mode, action: "zclaude router off" }
        : { label: "mode", value: grey("sessions go straight to Anthropic"), action: "zclaude router on" },
      ...helpers,
      ...recent,
      ...movesLine(moves),
      ...routes,
      running,
      { label: "table", value: `${path}${exists ? "" : grey(" (defaults)")}`, action: "zclaude router config" },
    ],
    notes: [
      ...warnings,
      ...ROUTE_CLASSES.filter((klass) => table[klass].detail).map((klass) => `${klass}: ${table[klass].detail}`),
    ],
    hint: `Log: \`zclaude router log --summary\` · page: \`zclaude router open\` · requests pass through a local proxy (${TERMS_URL})`,
  };
}

/** "how long ago", short. */
function ago(at, now = Date.now()) {
  const seconds = Math.max(0, Math.round((now - at) / 1000));
  return seconds < 90 ? `${seconds} s ago` : `${Math.round(seconds / 60)} min ago`;
}

/**
 * The accounts and alternates answering now, one line each: a session served
 * on its own account says so, one moved elsewhere names both.
 * @param {import("./router/serving.js").Serving} serving
 */
export function servingLines(serving, now = Date.now()) {
  const lines = [];
  for (const one of serving.accounts) {
    const moved = one.session && one.session !== one.account;
    const whose = one.session ? `${one.session}'s sessions` : "sessions";
    const where = moved ? `on ${one.account} (moved off ${one.session})` : `on ${one.account}`;
    lines.push(`${whose} ${where}, ${one.klass} ${ago(one.at, now)}`);
  }
  for (const one of serving.models)
    lines.push(`${one.klass} work on ${one.via}${grey(` (${one.model ?? "?"})`)}, ${ago(one.at, now)}`);
  if (lines.length === 0) lines.push(grey(`nothing answered in the last ${Math.round(serving.windowMs / 60_000)} min`));
  return lines;
}

// -------------------------------------------------------------------- route

async function cmdRoute({ env, args, options }) {
  const [klass, ...names] = args;
  if (!klass) {
    throw usageError("Which class of model?", `zclaude router route sonnet glm   (of: ${ROUTE_CLASSES.join(", ")})`);
  }
  if (!ROUTE_CLASSES.includes(klass)) {
    throw usageError(`"${klass}" is not a class zclaude routes.`, `One of: ${ROUTE_CLASSES.join(", ")}.`);
  }
  const { config } = await loadRouterConfig({ env });
  if (names.length === 0) {
    const { targets } = candidatesFor(config, klass);
    const chain = targets.map((one) => describeTarget(one, config.anthropic)).join(grey(" then "));
    process.stdout.write(`${klass} ${grey("→")} ${chain || grey("nowhere")}\n`);
    return EXIT.OK;
  }

  const next = { ...config, routes: { ...config.routes, [klass]: { to: names } } };
  const profiles = (await listRegistered(env)).filter((one) => one.provider === "anthropic").map((one) => one.name);
  const { ok, errors } = validateRouteTable(next, { profiles });
  if (!ok) {
    for (const problem of errors) warn(`${problem.path}: ${problem.message}`);
    // Nothing is applied on a partial failure. A half-written table routes
    // some classes and strands others, which is harder to diagnose than a
    // refusal.
    throw usageError("The route table was not changed.");
  }
  await writeRouterConfig(next, { env });
  success(`${klass} now goes to ${names.join(", then ")}.`);
  if (names.length === 1) {
    info(`That pins ${klass}: when ${names[0]} is spent, those requests wait and then fail rather than move.`);
  }
  if (options.json) process.stdout.write(`${JSON.stringify({ klass, to: names }, null, 2)}\n`);
  return EXIT.OK;
}

// ------------------------------------------------------------------- models

async function cmdModels({ env, options, security, fetchImpl }) {
  const all = await listAllModels({ env, security, fetchImpl, force: Boolean(options.force) });
  const { config } = await loadRouterConfig({ env });
  if (options.json) {
    process.stdout.write(`${JSON.stringify(all, null, 2)}\n`);
    return EXIT.OK;
  }
  for (const [provider, catalogue] of Object.entries(all)) {
    const note = catalogue.detail ? `${catalogue.source}: ${catalogue.detail}` : catalogue.source;
    process.stdout.write(`${provider} ${grey(`(${note}, ${catalogue.models.length} models)`)}\n`);
    for (const model of catalogue.models.slice(0, 8)) {
      process.stdout.write(`  ${model.id}${model.fast ? grey("  fast") : ""}\n`);
    }
  }
  // What each selector resolves to today, which is the question somebody
  // editing a route table actually has.
  const zaiTargets = Object.entries(config.targets).filter(([, target]) => target.kind === "zai");
  if (zaiTargets.length > 0) process.stdout.write(`\n${grey("targets resolve to")}\n`);
  for (const [name, target] of zaiTargets) {
    const { id, detail } = resolveModel(target.model, all.zai);
    process.stdout.write(`  ${name.padEnd(12)} ${target.model.padEnd(14)} ${grey("→")} ${id ?? grey("nothing")}\n`);
    if (detail) warn(`  ${detail}`);
  }
  return EXIT.OK;
}

// -------------------------------------------------------------- the process

/**
 * Ten minutes: longer than any turn boundary an open session waits for before
 * moving off a router that was turned off, so nobody is cut mid-turn.
 */
const IDLE_EXIT_MS = 10 * 60_000;

/**
 * `zclaude router serve`: be the machine's router. The service runs this
 * (router/daemon.js); it is in no help page and no "One of:" list. Once routing
 * is turned off and nothing has been served for a while it exits cleanly, and
 * the service manager leaves a clean exit down until `router on`.
 */
async function cmdServe({ env, options, security, fetchImpl }) {
  // The router itself loads only here, so `router status` and the rest stay light.
  const { serve } = await import("./router/service.js");
  const started = await serve({
    env,
    security,
    fetchImpl,
    port: options.port === undefined ? undefined : Number(options.port),
  });
  for (const warning of started.warnings) warn(warning);
  success(`Routing on ${started.url}.`);
  info("Every routed session on this machine uses this one; `zclaude router open` shows the page.");
  const idle = setInterval(async () => {
    const { config } = await loadRouterConfig({ env });
    const health = await probe(started.url, { fetchImpl });
    const last = Number(health?.lastServedAt ?? 0) || Date.now() - Number(health?.uptimeMs ?? 0);
    if (config.enabled || Date.now() - last <= IDLE_EXIT_MS) return;
    info("Routing is off and nothing has been served for ten minutes; stopping.");
    clearInterval(idle);
    await started.close();
  }, 60_000);
  idle.unref?.();
  await started.until();
  clearInterval(idle);
  return EXIT.OK;
}

async function cmdLog({ env, options }) {
  const wanted = Number(options.number) > 0 ? Number(options.number) : 50;
  // The shared file, which every router writes, the per-session ones included.
  const entries = await readLedgerFile({ env, limit: options.summary ? Number.MAX_SAFE_INTEGER : wanted });
  if (options.summary) {
    const summary = summarise(entries);
    if (options.json) process.stdout.write(`${JSON.stringify(summary, null, 2)}\n`);
    else for (const line of formatSummary(summary)) process.stdout.write(`${line}\n`);
    return EXIT.OK;
  }
  if (options.json) {
    process.stdout.write(`${JSON.stringify(entries, null, 2)}\n`);
    return EXIT.OK;
  }
  if (entries.length === 0) {
    info("Nothing routed yet.");
    return EXIT.OK;
  }
  for (const entry of entries) {
    const when = new Date(entry.at).toTimeString().slice(0, 8);
    // Cache reads are most of an agentic turn's input tokens, so leaving them
    // out makes a 24k-token turn read as two.
    const cached = entry.usage?.cacheRead ? ` +${entry.usage.cacheRead}c` : "";
    const tokens = entry.usage ? `${entry.usage.input ?? 0}in/${entry.usage.output ?? 0}out${cached}` : grey("—");
    const where =
      entry.via && entry.via !== entry.target ? `${entry.target}${grey("→")}${entry.via}` : (entry.target ?? "—");
    // Shown only when it happened: "1 try" on every line would be noise, and a
    // request that took two is the one worth noticing.
    const tries = entry.attempts > 1 ? grey(`  ${entry.attempts} tries`) : "";
    process.stdout.write(
      `${grey(when)}  ${String(entry.status).padEnd(4)} ${entry.klass.padEnd(7)} ${where.padEnd(18)} ${String(entry.model ?? "").padEnd(28)} ${String(entry.ms).padStart(6)}ms  ${tokens}${tries}\n`,
    );
    if (entry.error) warn(`  ${entry.error}`);
  }
  return EXIT.OK;
}

async function cmdOpen({ env, options }) {
  const answer = await askRouter(env, "/__zclaude/healthz");
  if (!answer) {
    throw usageError("No shared router is running.", "Start one with `zclaude router serve`.");
  }
  const response = await fetch(`${routerUrl(answer.state)}/__zclaude/ticket`, {
    method: "POST",
    headers: { authorization: `Bearer ${answer.state.token}` },
    signal: AbortSignal.timeout(3000),
  }).catch(() => null);
  if (!response?.ok) throw usageError("The router would not issue a link.", "Try `zclaude router status`.");
  const { url, expiresInMs } = await response.json();

  // The link carries a single-use ticket rather than the router's token, so
  // nothing long-lived lands in browser history.
  info(`${url}  ${grey(`(single use, ${Math.round(expiresInMs / 1000)}s)`)}`);
  if (options.print) return EXIT.OK;
  await new Promise((resolve) => {
    execFile(process.platform === "darwin" ? "open" : "xdg-open", [url], () => resolve());
  });
  return EXIT.OK;
}

// ------------------------------------------------------------------ on / off

export const TERMS_URL = "https://code.claude.com/docs/en/legal-and-compliance";

/**
 * What passthrough routing risks. The session's own login goes to Anthropic
 * unchanged and zclaude never reads it, but it does travel through a process
 * that is not Claude Code, which is what Anthropic's terms speak to.
 */
export const PASSTHROUGH_RISK = Object.freeze([
  "Routing sends your sessions' requests through a small proxy in zclaude's process on this machine. Requests for Anthropic carry your session's own login unchanged; zclaude does not read, store or refresh it.",
  `Anthropic's terms say third parties "may not collect, store, or intermediate Claude.ai credentials or session tokens": ${TERMS_URL}. Whether a proxy of your own Claude Code on your own machine counts is not something zclaude can tell you.`,
  "Sonnet- and haiku-class requests that one of your alternates (your own model servers, Z.ai) answers never reach Anthropic at all.",
  "When a session's own account is full (95% of a window, or its quota spent), its requests move to your account with the most room: zclaude then reads that account's login and sends them with it, as balancing does, until the session's own account has room again.",
]);

/** What balancing risks: zclaude reads and injects your accounts' logins. */
export const ROUTER_RISK = Object.freeze([
  "Balancing puts your Claude subscription logins (Pro, Max, Team) behind a local proxy: zclaude reads each account's login and sends requests to Anthropic with it, from zclaude's process, not from Claude Code.",
  `Anthropic's terms say third parties "may not collect, store, or intermediate Claude.ai credentials or session tokens" or "route requests through Free, Pro, Max, or Ultra plan credentials": ${TERMS_URL}`,
  "better-ccflare, a proxy that does the same thing, warns that Anthropic bans subscription accounts used outside Claude Code. zclaude cannot tell you whether your own use is allowed, and an account it gets actioned is yours.",
  "Routes that only send work to Z.ai use a Z.ai key and are not affected. Launching a profile without the router runs the unmodified claude and is not affected either.",
]);

/** Whether any class of model would reach Anthropic through the router. */
export function routesAnthropic(config) {
  return ROUTE_CLASSES.some((klass) => candidatesFor(config, klass).targets.some((one) => one.kind === "anthropic"));
}

/**
 * Say what routing risks, and take a yes before turning it on. A terminal is
 * asked, defaulting to no; a script has to pass --yes, which is the record
 * that somebody read this.
 */
export async function acceptRisk({ options, interactive, balanced = true }) {
  const risk = balanced ? ROUTER_RISK : PASSTHROUGH_RISK;
  warn(risk[0]);
  for (const line of risk.slice(1)) info(`  ${line}`);
  if (options.yes) return;
  if (!interactive) {
    throw usageError("Routing was not turned on.", "Pass --yes to turn it on having read the above.");
  }
  const choice = await confirmChoice(
    "Turn routing on for your Anthropic accounts anyway?",
    [
      { name: "No, leave it off", value: "no" },
      { name: "Yes, I accept the risk to these accounts", value: "yes" },
    ],
    "no",
  );
  if (choice !== "yes") throw new InterruptedError("Routing was left off.");
}

async function cmdOn({ env, options, interactive = false }) {
  const { config } = await loadRouterConfig({ env });
  const profiles = (await listRegistered(env)).filter((one) => one.provider === "anthropic").map((one) => one.name);
  const anthropic = options.balanced ? "balanced" : "sticky";
  const next = { ...config, enabled: true, anthropic };
  const { ok, errors } = validateRouteTable(next, { profiles });
  if (!ok) {
    // Refused rather than turned on with a broken table: the failure would
    // otherwise appear inside somebody's next session as a 503.
    for (const problem of errors) warn(`${problem.path}: ${problem.message}`);
    throw usageError("The route table has problems, so routing was not turned on.", `Edit ${routerConfigPath(env)}.`);
  }
  await acceptRisk({ options, interactive, balanced: anthropic === "balanced" });
  await writeRouterConfig(next, { env });
  const daemon = await installDaemon({ env, logDir: logsDir(env) });
  if (!daemon.installed) warn(`The router service did not start (${daemon.detail ?? daemon.mechanism}).`);
  else if (!(await ensureRouter({ env })))
    warn("The router service is installed but not answering yet; `zclaude router status` checks again.");
  success(
    anthropic === "balanced"
      ? "Routing is on, balanced: the main agent goes to whichever of your accounts has the most room, and each conversation stays where its cache is."
      : "Routing is on, sticky: each session stays on its own account, and sonnet- and haiku-class work goes to your alternates first.",
  );
  info("New sessions use it; open editor sessions move over at their next turn boundary.");
  info(
    "`zclaude router status` shows the alternates; `zclaude account add <name> --provider vllm` adds a server of your own.",
  );
  return EXIT.OK;
}

/**
 * The account `auto` last stood for: the profile the newest recorded session
 * started on, or, with none, the one auto would choose now.
 * @returns {Promise<string | null>}
 */
async function lastUsedAccount(env, { now = Date.now() } = {}) {
  const known = new Set(
    (await listRegistered(env)).filter((one) => one.provider === "anthropic").map((one) => one.name),
  );
  known.add(DEFAULT_ACCOUNT);
  const newest = (await readSessions({ env }))
    .filter((one) => known.has(one.profile))
    .toSorted((a, b) => b.startedAt - a.startedAt)[0];
  if (newest) return newest.profile;
  const { accounts } = await inventory({ env, now });
  return pick(accounts ?? [], "opus", { now }).target ?? null;
}

/**
 * Routing off: new sessions start unrouted on the account in use. `auto`
 * chooses per session by the room each account has, which is the router's
 * kind of decision, so it is settled to the account it last stood for and the
 * account stays put until someone chooses another. Only the kill switch
 * (`zclaude off`) goes back to the default login.
 */
async function cmdOff({ env }) {
  const { config } = await loadRouterConfig({ env });
  await writeRouterConfig({ ...config, enabled: false }, { env });
  let on = (await readAccounts(env)).active;
  if (on === AUTO_ACCOUNT) {
    const last = await lastUsedAccount(env).catch((error) => {
      log.warn("router", "no last account for auto", { error });
      return null;
    });
    if (last) {
      await setActive(last, env);
      on = last;
    }
  }
  success(
    `Routing is off. New sessions start on ${on} without the router; open editor sessions move over at their next turn boundary.`,
  );
  if (await readRouterState(env))
    info(
      "The router goes on serving sessions still pointed at it, and stops by itself ten minutes after the last one.",
    );
  return EXIT.OK;
}

// -------------------------------------------------------------------- config

/**
 * `router config [--init]`: the route table and the file it lives in. --init
 * writes the defaults to that file and leaves a file already there alone.
 */
async function cmdConfig({ env, args, options }) {
  if (args.length > 0)
    throw usageError(
      "`zclaude router config` takes no subcommand.",
      "It prints the route table; --init writes it to its file.",
    );
  if (options.init) {
    const written = await initRouterConfig({ env, force: Boolean(options.force) });
    if (written.written) success(`Wrote ${written.path}.`);
    else info(`${written.path} was left alone: ${written.reason}.`);
    return EXIT.OK;
  }
  const loaded = await loadRouterConfig({ env });
  // With --json the whole answer, which carries the path and any warning; the
  // table alone otherwise, on the line after where it lives.
  if (options.json) process.stdout.write(`${JSON.stringify(loaded, null, 2)}\n`);
  else
    process.stdout.write(
      `${routerConfigPath(env)}${loaded.exists ? "" : grey("  (defaults; not written yet)")}\n${JSON.stringify(loaded.config, null, 2)}\n`,
    );
  return EXIT.OK;
}

// `serve` is what the router service runs (router/daemon.js). It works and is
// in no help page, README or "One of:" list, like `sync watch` and `self renew`.
const SUBCOMMANDS = {
  status: cmdStatus,
  on: cmdOn,
  off: cmdOff,
  route: cmdRoute,
  models: cmdModels,
  serve: cmdServe,
  log: cmdLog,
  open: cmdOpen,
  config: cmdConfig,
};
/** The subcommands a person is offered, which the help and the README document. */
export const ROUTER_SUBCOMMANDS = Object.freeze(Object.keys(SUBCOMMANDS).filter((sub) => sub !== "serve"));

/**
 * @param {{options: object, env: NodeJS.ProcessEnv}} context
 * @param {{security?: object, fetchImpl?: typeof fetch, interactive?: boolean}} [deps]
 */
export function cmdRouterGroup(context, deps = {}) {
  const [sub = "status", ...rest] = context.options.args ?? [];
  if (!Object.hasOwn(SUBCOMMANDS, sub)) {
    throw usageError(`\`zclaude router ${sub}\` is not a command.`, `One of: ${ROUTER_SUBCOMMANDS.join(", ")}.`);
  }
  log.debug("router", "command", { sub });
  return SUBCOMMANDS[sub]({ ...context, ...deps, args: rest });
}
