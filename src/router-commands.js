// `zclaude router`: the route table, and the process that serves it.
//
// One router for the machine (router/daemon.js), which every session started
// through zclaude talks to: `zclaude <profile>`, a plain `claude` through the
// shim, every editor panel through the wrapper. Sessions never depend on a
// router being up: one that is not answering leaves a launch unrouted, and a
// session moves off a router that was turned off at its next turn boundary.
//
// What it does: the main agent stays on each session's own account (sticky)
// or is spread across all your accounts by the room each has (balanced), and
// sonnet- and haiku-class work goes to the alternates first, your own model
// servers and then Z.ai, falling back to Anthropic.

import { execFile } from "node:child_process";

import { listAllModels, resolveModel } from "./router/catalogue.js";
import {
  ALTERNATE_CLASSES,
  ROUTE_CLASSES,
  initRouterConfig,
  withoutTrailingSlashes,
  loadRouterConfig,
  routerConfigPath,
  writeRouterConfig,
} from "./router/config.js";
import { ensureRouter, probe, readRouterState, routerUrl, serve, stopRouter } from "./router/service.js";
import { installDaemon } from "./router/daemon.js";
import { zclaudeHome } from "./config.js";
import { candidatesFor, validateRouteTable } from "./router/table.js";
import { probeEndpoint } from "./router/endpoints.js";
import { readLedgerFile } from "./router/ledger-file.js";
import { formatSummary, summarise } from "./router/report.js";
import { EXIT, InterruptedError, usageError } from "./errors.js";
import { log } from "./logger.js";
import { listRegistered } from "./profiles/registry.js";
import { info, paint, success, warn } from "./ui/log.js";
import { confirmChoice } from "./ui/wizard.js";

const grey = (text) => paint(text, "grey", process.stdout);
const label = (text) => grey(text.padEnd(10));

/** Where the router service writes its output. */
function logsDirOf(env) {
  return `${zclaudeHome(env)}/logs`;
}

/** How a target reads in a chain, short enough to fit several on a line. */
function describeTarget(target, anthropic = "sticky") {
  if (target.kind === "zai") return `zai:${target.model}`;
  if (target.kind === "session") return anthropic === "balanced" ? "your accounts (balanced)" : "own login";
  if (target.kind === "alternates") return "alternates";
  if (target.kind === "endpoint") return target.name;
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
  const out = [];
  const listed = Object.entries(config.targets);
  for (const [name, target] of listed) {
    if (target.kind !== "endpoint") continue;
    const up = await fetchImpl(`${target.url}/v1/models`, { signal: AbortSignal.timeout(2500) })
      .then((response) => response.ok)
      .catch(() => false);
    const context = target.contextWindow ? `${target.contextWindow} tokens` : "context unknown";
    out.push({
      name,
      kind: "endpoint",
      up,
      detail: `${target.model} at ${target.url}, ${context}, ${target.tools ? "tools" : "no tools"}, for ${target.classes.join("/")}`,
    });
  }
  const registered = await listRegistered(env);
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

  const alternates = await alternatesNow(config, env);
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
      targets: config.targets,
      routes: table,
    };
    process.stdout.write(`${JSON.stringify(summary, null, 2)}\n`);
    return EXIT.OK;
  }

  process.stdout.write(`${label("routing")}${config.enabled ? "on" : grey("off (`zclaude router on`)")}\n`);
  process.stdout.write(
    `${label("mode")}${config.anthropic === "balanced" ? "balanced: the main agent spread across your accounts by the room each has, zclaude injecting their logins" : "sticky: each session on its own account and login, untouched"}\n`,
  );
  process.stdout.write(`${label("risk")}${grey(`Anthropic traffic passes through a local proxy; see ${TERMS_URL}`)}\n`);
  for (const one of alternates) {
    const reach = one.up === null ? "" : one.up ? "up" : "unreachable";
    process.stdout.write(`${label("alternate")}${one.name}  ${grey(one.detail)}  ${reach}\n`);
  }
  if (alternates.length === 0) info("No alternates yet: add a Z.ai profile, or `zclaude router endpoint add`.");
  if (state && health) {
    process.stdout.write(
      `${label("serving")}${routerUrl(state)} ${grey(`pid ${state.pid}, ${health.served} served`)}\n`,
    );
  } else if (state) {
    process.stdout.write(`${label("serving")}${grey(`recorded at ${routerUrl(state)}, but it is not answering`)}\n`);
  } else {
    process.stdout.write(`${label("serving")}${grey("nothing shared is running")}\n`);
    info("`zclaude router serve` starts one; a launch without it routes inside its own zclaude.");
  }
  process.stdout.write(`${label("table")}${path}${exists ? "" : grey("  (defaults; not written yet)")}\n`);
  for (const warning of warnings) warn(warning);

  const width = Math.max(...ROUTE_CLASSES.map((klass) => klass.length));
  for (const klass of ROUTE_CLASSES) {
    const entry = table[klass];
    const chain = entry.to.join(grey(" then ")) || grey("nowhere");
    process.stdout.write(`  ${klass.padEnd(width)}  ${chain}${entry.pinned ? grey("  (pinned)") : ""}\n`);
    if (entry.detail) warn(`  ${klass}: ${entry.detail}`);
  }
  return EXIT.OK;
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
    const chain = targets.map((one) => describeTarget(one)).join(grey(" then "));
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
 * `zclaude router serve`: be the machine's router, which is what the service
 * runs. Once routing is turned off and nothing has been served for a while,
 * it exits cleanly, and the service manager leaves it down until `router on`.
 */
async function cmdServe({ env, options, security, fetchImpl }) {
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

async function cmdStop({ env }) {
  const stopped = await stopRouter({ env });
  if (stopped.stopped) success(`Stopped the router (pid ${stopped.pid}).`);
  else info(`Nothing stopped: ${stopped.reason}.`);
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

/**
 * Turn routing on for launches from this machine.
 *
 * `--session-only` is accepted and is the only mode there is, so a script
 * written today keeps working when a machine-wide mode exists and stops meaning
 * something different the day it arrives.
 */
export const TERMS_URL = "https://code.claude.com/docs/en/legal-and-compliance";

/**
 * What routing an Anthropic class risks, said before it is turned on.
 *
 * The router is a local proxy: a routed session's requests reach Anthropic
 * through zclaude's process, carrying the access token of whichever profile
 * answers. That is zclaude acting as the client with a subscription login,
 * which Anthropic's terms address directly. Plain `zclaude <profile>` launches
 * the unmodified `claude` with its own login and is not what this is about.
 */
/**
 * What passthrough routing risks. The session's own login goes to Anthropic
 * unchanged and zclaude never reads it, but it does travel through a process
 * that is not Claude Code, which is what Anthropic's terms speak to.
 */
export const PASSTHROUGH_RISK = Object.freeze([
  "Routing sends your sessions' requests through a small proxy in zclaude's process on this machine. Requests for Anthropic carry your session's own login unchanged; zclaude does not read, store or refresh it.",
  `Anthropic's terms say third parties "may not collect, store, or intermediate Claude.ai credentials or session tokens": ${TERMS_URL}. Whether a proxy of your own Claude Code on your own machine counts is not something zclaude can tell you.`,
  "Sonnet- and haiku-class requests that one of your alternates (your own model servers, Z.ai) answers never reach Anthropic at all.",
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
  const daemon = await installDaemon({ env, logDir: logsDirOf(env) });
  if (!daemon.installed) warn(`The router service did not start (${daemon.detail ?? daemon.mechanism}).`);
  else if (!(await ensureRouter({ env })))
    warn("The router service is installed but not answering yet; `zclaude router status` checks again.");
  success(
    anthropic === "balanced"
      ? "Routing is on, balanced: the main agent goes to whichever of your accounts has the most room, and each conversation stays where its cache is."
      : "Routing is on, sticky: each session stays on its own account, and sonnet- and haiku-class work goes to your alternates first.",
  );
  info("New sessions use it; open editor sessions move over at their next turn boundary.");
  info("`zclaude router status` shows the alternates; `zclaude router endpoint add` adds one of your own.");
  return EXIT.OK;
}

async function cmdOff({ env }) {
  const { config } = await loadRouterConfig({ env });
  await writeRouterConfig({ ...config, enabled: false }, { env });
  success(
    "Routing is off. New sessions go straight to Anthropic; open editor sessions move over at their next turn boundary.",
  );
  const state = await readRouterState(env);
  if (state) info("A shared router is still serving; `zclaude router stop` ends it.");
  return EXIT.OK;
}

// -------------------------------------------------------------------- config

async function cmdConfig({ env, args, options }) {
  const [action = "show"] = args;
  if (action === "path") {
    process.stdout.write(`${routerConfigPath(env)}\n`);
    return EXIT.OK;
  }
  if (action === "init") {
    const written = await initRouterConfig({ env, force: Boolean(options.force) });
    if (written.written) success(`Wrote ${written.path}.`);
    else info(`${written.path} was left alone: ${written.reason}.`);
    return EXIT.OK;
  }
  if (action !== "show")
    throw usageError(`\`zclaude router config ${action}\` is not a command.`, "One of: show, init, path.");
  const loaded = await loadRouterConfig({ env });
  process.stdout.write(`${JSON.stringify(options.json ? loaded : loaded.config, null, 2)}\n`);
  return EXIT.OK;
}

function listEndpoints(endpoints, options) {
  if (options.json) {
    process.stdout.write(`${JSON.stringify(Object.fromEntries(endpoints), null, 2)}\n`);
    return EXIT.OK;
  }
  if (endpoints.length === 0)
    info("No endpoints. `zclaude router endpoint add <name> --url http://host:port` adds one.");
  for (const [key, target] of endpoints) {
    const context = target.contextWindow ? `${target.contextWindow} tokens` : "context unknown";
    const tools = target.tools ? "parses tool calls" : grey("no tool calls");
    const classes = grey(`for ${target.classes.join(", ")}`);
    process.stdout.write(`${key.padEnd(12)} ${target.url}  ${target.model}  ${grey(context)}  ${tools}  ${classes}\n`);
  }
  return EXIT.OK;
}

async function removeEndpoint(config, name, env) {
  if (config.targets[name]?.kind !== "endpoint") throw usageError(`There is no endpoint called "${name}".`);
  const targets = { ...config.targets };
  delete targets[name];
  await writeRouterConfig({ ...config, targets }, { env });
  success(`Removed the endpoint "${name}".`);
  return EXIT.OK;
}

/** Ask the server what it serves and record the answers, for add and for probe. */
async function recordEndpoint({ config, name, existing, options, env, fetchImpl }) {
  const url = withoutTrailingSlashes(options.url ?? existing?.url ?? "");
  if (!/^https?:\/\//u.test(url)) throw usageError("An endpoint needs --url, such as http://ml.gramini.lan:8003.");
  info(`Asking ${url} what it serves…`);
  const found = await probeEndpoint({ url, model: options.model ?? existing?.model ?? null, fetchImpl }).catch(
    (error) => {
      throw usageError(`Could not use ${url}: ${error.message}`);
    },
  );
  const classes = existing?.classes ?? [...ALTERNATE_CLASSES];
  const target = {
    kind: "endpoint",
    url,
    model: found.model,
    contextWindow: found.contextWindow,
    tools: found.tools,
    classes,
  };
  await writeRouterConfig({ ...config, targets: { ...config.targets, [name]: target } }, { env });
  const tools = found.tools ? "parses tool calls" : "no tool calls";
  success(`${name}: ${found.model}, ${found.contextWindow ?? "unknown"} tokens of context, ${tools}.`);
  if (!found.tools) {
    warn(`  ${name} is offered only requests without tools, which leaves out most subagent work: ${found.toolsDetail}`);
    info(
      "  vLLM parses tool calls when started with --enable-auto-tool-choice and a --tool-call-parser for its model.",
    );
  }
  info(
    `It answers ${classes.join(" and ")}-class work ahead of Z.ai when a request fits. Routing has to be on: \`zclaude router on\`.`,
  );
  return EXIT.OK;
}

/**
 * `zclaude router endpoint add|list|remove|probe`: your own model servers as
 * alternates. Adding one asks it what it serves, how long a context, and
 * whether it parses tool calls, and records the answers in the route table.
 */
async function cmdEndpoint({ env, args, options, fetchImpl = fetch }) {
  const [action = "list", name] = args;
  const { config } = await loadRouterConfig({ env });
  const endpoints = Object.entries(config.targets).filter(([, target]) => target.kind === "endpoint");
  if (action === "list") return listEndpoints(endpoints, options);
  if (!name || !/^[\w.-]+$/u.test(name))
    throw usageError("An endpoint needs a name of letters, digits, dots, dashes or underscores.");
  if (action === "remove") return removeEndpoint(config, name, env);
  const existing = config.targets[name];
  if (action === "add" && existing) throw usageError(`"${name}" is already a target in the route table.`);
  if (action === "probe" && existing?.kind !== "endpoint") throw usageError(`There is no endpoint called "${name}".`);
  if (action !== "add" && action !== "probe")
    throw usageError("`zclaude router endpoint` takes add, list, remove or probe.");
  return recordEndpoint({ config, name, existing, options, env, fetchImpl });
}

const SUBCOMMANDS = {
  endpoint: cmdEndpoint,
  status: cmdStatus,
  on: cmdOn,
  off: cmdOff,
  routes: cmdStatus,
  route: cmdRoute,
  models: cmdModels,
  serve: cmdServe,
  stop: cmdStop,
  log: cmdLog,
  open: cmdOpen,
  config: cmdConfig,
};
export const ROUTER_SUBCOMMANDS = Object.freeze(Object.keys(SUBCOMMANDS));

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
