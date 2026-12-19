// The route table: which account or provider answers each class of model.
//
// Plain JSON at ~/.zclaude/router.json, read with `JSON.parse` and nothing
// else, on the same contract as auto.json: a missing file is normal, a
// malformed one is a warning and the built-in defaults, never an error. A
// half-parsed config that routes somewhere surprising is worse than no config.
//
// Two levels, because the same account appears in several classes. Targets are
// named once and classes reference them by name, so pinning a class is a
// one-word edit and a page can render a dropdown over a fixed set. A class's
// list is both its fallback chain and its retry order, which is one concept
// rather than two.
//
// Routes reference targets only, never other routes. `"to": ["sonnet"]` as
// shorthand would be convenient and would introduce cycles, which means a cycle
// detector, which means a class of bug for a feature nobody asked for.
//
// No model version is written down here. A Z.ai target says `latest` or
// `latest:fast` and catalogue.js resolves it against what the provider
// currently publishes, so a table written today still means "the current model"
// next year.

import { mkdir, readFile, rename, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";

import { zclaudeHome } from "../config.js";
import { log } from "../logger.js";

/** The classes a request can be, matching `classOf` plus the one it cannot name. */
export const ROUTE_CLASSES = Object.freeze(["fable", "opus", "sonnet", "haiku", "unknown"]);
/**
 * Where a request can go.
 * - session: Anthropic, with the session's own login passed through untouched
 *   (zclaude reads no Anthropic credential for it);
 * - anthropic: Anthropic, with a profile's login read and injected by zclaude
 *   (account rotation, the opt-in mode);
 * - zai: a Z.ai GLM Coding Plan, with that profile's key;
 * - endpoint: any server speaking Anthropic's Messages API, such as vLLM;
 * - alternates: every endpoint and Z.ai profile that can take the request,
 *   expanded when the request arrives.
 */
export const TARGET_KINDS = Object.freeze(["session", "anthropic", "zai", "endpoint", "alternates"]);
/**
 * sticky: each session's requests stay on its own account (its own login,
 * passed through untouched) and its model mappings. balanced: the main agent
 * is spread across all your Anthropic accounts by the room each has left,
 * steering off accounts nearing a limit; zclaude reads and injects their
 * logins to do it.
 */
export const ANTHROPIC_MODES = Object.freeze(["sticky", "balanced"]);
/** The classes an endpoint answers unless told otherwise: the work subagents and helpers ask for. */
export const ALTERNATE_CLASSES = Object.freeze(["sonnet", "haiku"]);
export const CONFIG_VERSION = 2;

export const HOST = "127.0.0.1";

export const DEFAULT_ROUTER_CONFIG = Object.freeze({
  _readme: Object.freeze([
    "zclaude router — which account or provider answers each class of model.",
    "",
    "The default: the main agent (opus, fable) goes to Anthropic with your session's own login, passed",
    "through untouched. Sonnet- and haiku-class work, which is what subagents and helpers ask for, goes to",
    "the alternates first: your own endpoints (vLLM and the like, `zclaude router endpoint add`), then each",
    "Z.ai profile's GLM model (latest for sonnet, latest:fast for haiku); and back to your own login when",
    "none of them can take the request (too large, needs tools they lack, or unreachable).",
    "",
    "targets: somewhere a request can go, named once and referenced by the routes below. Kinds: session",
    "(your session's own login), anthropic (a profile's login, read by zclaude; `profile: auto` is the",
    "account with most room), zai (a Z.ai profile, with a model selector), endpoint (an Anthropic-Messages",
    "server: url, model, contextWindow, tools, classes) and alternates (every endpoint and Z.ai profile).",
    "",
    "routes: one ordered list of targets per class; the first that can take a request wins.",
    "",
    "anthropic: sticky (default) or balanced. Sticky keeps each session on its own account. Balanced spreads",
    "the session targets across all your Anthropic accounts by the room each has left, which means zclaude",
    "reads and injects their logins.",
    "",
    "hold: what to do when nothing in the chain can take the request. The ceiling is capped in code at",
    "240s, inside Claude Code's own 300s stream watchdog.",
  ]),
  version: CONFIG_VERSION,
  enabled: false,
  mode: "session",
  anthropic: "sticky",
  port: 34_317,
  targets: Object.freeze({
    session: Object.freeze({ kind: "session" }),
    alternates: Object.freeze({ kind: "alternates" }),
    any: Object.freeze({ kind: "anthropic", profile: "auto" }),
  }),
  routes: Object.freeze({
    fable: Object.freeze({ to: ["session"] }),
    opus: Object.freeze({ to: ["session"] }),
    sonnet: Object.freeze({ to: ["alternates", "session"] }),
    haiku: Object.freeze({ to: ["alternates", "session"] }),
    unknown: Object.freeze({ to: ["session"] }),
  }),
  affinity: Object.freeze({ enabled: true, ttlMs: 300_000 }),
  hold: Object.freeze({ enabled: true, ceilingMs: 240_000, pollMs: 5000 }),
  limits: Object.freeze({ bodyBytes: 67_108_864, upstreamTimeoutMs: 600_000 }),
  burst: Object.freeze({ maxAttempts: 2, maxWaitMs: 10_000, quotaThresholdMs: 60_000 }),
});

/**
 * The hold ceiling is clamped here rather than left to the file.
 *
 * Claude Code aborts a silent stream after 300s on a gateway connection. A hold
 * past that is not a longer wait, it is a request the client has already given
 * up on, so no edit to this file can ask for one.
 */
export const MAX_HOLD_MS = 240_000;

export function routerConfigPath(env = process.env) {
  return join(zclaudeHome(env), "router.json");
}

/** A number inside its bounds, or the default, with a warning naming the key. */
function bounded(value, { min, max, fallback, key, warnings }) {
  const number = Number(value);
  if (!Number.isFinite(number)) return fallback;
  const clamped = Math.min(max, Math.max(min, number));
  if (clamped !== number) warnings.push(`${key} was ${number}; using ${clamped}.`);
  return clamped;
}

/** One target as the file has it, or null with a warning. */
function readTarget(name, entry, warnings) {
  const kind = TARGET_KINDS.includes(entry?.kind) ? entry.kind : null;
  const text = (value) => (typeof value === "string" && value.trim() ? value.trim() : null);
  if (!kind) {
    warnings.push(`target "${name}" has no usable kind, so it was dropped.`);
    return null;
  }
  if (kind === "session" || kind === "alternates") return { kind };
  if (kind === "endpoint") return readEndpoint(name, entry, warnings);
  // A Z.ai model is required because Z.ai will not guess one, but it is a
  // selector rather than an id: "latest" is the whole point of this file.
  if (kind === "zai") return { kind, zaiProfile: text(entry.zaiProfile), model: text(entry.model) ?? "latest" };
  // An Anthropic model override is optional, and off by default: rewriting one
  // Anthropic model to another is a separate wish from routing.
  return { kind, profile: text(entry.profile) ?? "auto", model: text(entry.model) };
}

function readTargets(raw, warnings) {
  const targets = {};
  const given = Object.entries(raw ?? {});
  for (const [name, entry] of given) {
    if (name.startsWith("_")) continue;
    const target = readTarget(name, entry, warnings);
    if (target) targets[name] = target;
  }
  return targets;
}

/** A URL without trailing slashes, trimmed in a loop rather than a backtracking regex. */
export function withoutTrailingSlashes(text) {
  let out = String(text);
  while (out.endsWith("/")) out = out.slice(0, -1);
  return out;
}

/**
 * An endpoint target, or null with a warning. The URL is its base, before
 * `/v1/messages`; the context window and tool support are what
 * `zclaude router endpoint add` measured, and decide which requests it is
 * offered.
 */
function readEndpoint(name, entry, warnings) {
  let url = null;
  try {
    const parsed = new URL(String(entry.url ?? ""));
    if (parsed.protocol === "http:" || parsed.protocol === "https:") url = withoutTrailingSlashes(parsed.href);
  } catch {
    url = null;
  }
  const model = typeof entry.model === "string" && entry.model.trim() ? entry.model.trim() : null;
  if (!url || !model) {
    warnings.push(`endpoint "${name}" needs an http(s) url and a model, so it was dropped.`);
    return null;
  }
  const window = Number(entry.contextWindow);
  const classes = Array.isArray(entry.classes)
    ? entry.classes.filter((klass) => ROUTE_CLASSES.includes(klass))
    : [...ALTERNATE_CLASSES];
  return {
    kind: "endpoint",
    url,
    model,
    contextWindow: Number.isSafeInteger(window) && window > 0 ? window : null,
    tools: entry.tools === true,
    classes: classes.length > 0 ? classes : [...ALTERNATE_CLASSES],
  };
}

function readRoutes(raw, targets, warnings) {
  const routes = {};
  for (const klass of ROUTE_CLASSES) {
    const given = raw?.[klass]?.to;
    const listed = Array.isArray(given) ? given.filter((name) => typeof name === "string") : null;
    if (!listed) continue;
    const kept = listed.filter((name) => {
      if (Object.hasOwn(targets, name)) return true;
      // Named rather than swallowed. A route pointing at a target that was
      // renamed should say so, or the class silently falls through to nothing.
      warnings.push(`route "${klass}" names target "${name}", which does not exist.`);
      return false;
    });
    if (kept.length > 0) routes[klass] = { to: kept };
    else warnings.push(`route "${klass}" has no usable target left, so the default is used.`);
  }
  const keys = Object.keys(raw ?? {});
  for (const key of keys) {
    if (!key.startsWith("_") && !ROUTE_CLASSES.includes(key)) {
      warnings.push(`"${key}" is not a class of model zclaude routes, so it was ignored.`);
    }
  }
  return routes;
}

const KNOWN_KEYS = new Set([
  "_readme",
  "version",
  "enabled",
  "mode",
  "anthropic",
  "port",
  "targets",
  "routes",
  "affinity",
  "hold",
  "limits",
  "burst",
]);

/**
 * Read the route table, falling back to the defaults for anything missing.
 *
 * Never throws and never blocks a launch.
 * @param {{env?: NodeJS.ProcessEnv}} [options]
 * @returns {Promise<{config: object, path: string, exists: boolean, ok: boolean, warnings: string[]}>}
 */
export async function loadRouterConfig({ env = process.env } = {}) {
  const path = routerConfigPath(env);
  const warnings = [];
  let raw;
  let exists = false;
  try {
    raw = JSON.parse(await readFile(path, "utf8"));
    exists = true;
  } catch (error) {
    if (error?.code !== "ENOENT") {
      warnings.push(`${path} is not valid JSON, so the built-in defaults are in use: ${error.message}`);
      log.warn("router", "route table unreadable", { error });
      exists = true;
    }
    return { config: { ...DEFAULT_ROUTER_CONFIG }, path, exists, ok: !exists, warnings };
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    warnings.push(`${path} is not an object, so the built-in defaults are in use.`);
    return { config: { ...DEFAULT_ROUTER_CONFIG }, path, exists, ok: false, warnings };
  }

  const targets = { ...DEFAULT_ROUTER_CONFIG.targets, ...readTargets(raw.targets, warnings) };
  // A version-1 table routed everything to account rotation, which is now the
  // opt-in mode. Its targets stay; its routes give way to the default, once.
  const current = raw.version === CONFIG_VERSION;
  if (!current && raw.routes)
    warnings.push("the route table is from an older zclaude; its routes now use the default.");
  const routes = {
    ...DEFAULT_ROUTER_CONFIG.routes,
    ...(current && readRoutes(raw.routes, targets, warnings)),
  };

  for (const key of Object.keys(raw)) {
    if (!KNOWN_KEYS.has(key)) warnings.push(`${key} is not a setting the router knows, so it was ignored.`);
  }

  const config = {
    ...DEFAULT_ROUTER_CONFIG,
    targets,
    routes,
    enabled: raw.enabled === true,
    // Only ever "session" for now. A machine-wide mode writes into Claude
    // Code's own settings and is not built; reading one here would let a file
    // claim a state the code cannot honour.
    mode: "session",
    anthropic: ANTHROPIC_MODES.includes(raw.anthropic) ? raw.anthropic : DEFAULT_ROUTER_CONFIG.anthropic,
    port: bounded(raw.port, { min: 1024, max: 65_535, fallback: DEFAULT_ROUTER_CONFIG.port, key: "port", warnings }),
    ...readNumbers(raw, warnings),
  };
  return { config, path, exists, ok: warnings.length === 0, warnings };
}

/** The clamped numeric blocks, split out to keep the reader above readable. */
function readNumbers(raw, warnings) {
  return {
    affinity: {
      enabled: raw.affinity?.enabled !== false,
      ttlMs: bounded(raw.affinity?.ttlMs, {
        min: 0,
        max: 3_600_000,
        fallback: DEFAULT_ROUTER_CONFIG.affinity.ttlMs,
        key: "affinity.ttlMs",
        warnings,
      }),
    },
    hold: {
      enabled: raw.hold?.enabled !== false,
      ceilingMs: bounded(raw.hold?.ceilingMs, {
        min: 0,
        max: MAX_HOLD_MS,
        fallback: DEFAULT_ROUTER_CONFIG.hold.ceilingMs,
        key: "hold.ceilingMs",
        warnings,
      }),
      pollMs: bounded(raw.hold?.pollMs, {
        min: 500,
        max: 60_000,
        fallback: DEFAULT_ROUTER_CONFIG.hold.pollMs,
        key: "hold.pollMs",
        warnings,
      }),
    },
    limits: {
      bodyBytes: bounded(raw.limits?.bodyBytes, {
        min: 1_048_576,
        max: 536_870_912,
        fallback: DEFAULT_ROUTER_CONFIG.limits.bodyBytes,
        key: "limits.bodyBytes",
        warnings,
      }),
      upstreamTimeoutMs: bounded(raw.limits?.upstreamTimeoutMs, {
        min: 10_000,
        max: 3_600_000,
        fallback: DEFAULT_ROUTER_CONFIG.limits.upstreamTimeoutMs,
        key: "limits.upstreamTimeoutMs",
        warnings,
      }),
    },
    burst: {
      maxAttempts: bounded(raw.burst?.maxAttempts, {
        min: 0,
        max: 5,
        fallback: DEFAULT_ROUTER_CONFIG.burst.maxAttempts,
        key: "burst.maxAttempts",
        warnings,
      }),
      maxWaitMs: bounded(raw.burst?.maxWaitMs, {
        min: 0,
        max: 60_000,
        fallback: DEFAULT_ROUTER_CONFIG.burst.maxWaitMs,
        key: "burst.maxWaitMs",
        warnings,
      }),
      quotaThresholdMs: bounded(raw.burst?.quotaThresholdMs, {
        min: 1000,
        max: 600_000,
        fallback: DEFAULT_ROUTER_CONFIG.burst.quotaThresholdMs,
        key: "burst.quotaThresholdMs",
        warnings,
      }),
    },
  };
}

/**
 * Write the table back. Used by `zclaude router route` and by the local page.
 *
 * Temp file then rename, 0600, so a crash leaves either the old table or the
 * new one. This file is the user's to edit by hand, so `_readme` is preserved
 * rather than regenerated.
 * @param {object} config
 * @param {{env?: NodeJS.ProcessEnv}} [options]
 */
export async function writeRouterConfig(config, { env = process.env } = {}) {
  const path = routerConfigPath(env);
  const { _readme, ...rest } = config;
  const body = { _readme: _readme ?? DEFAULT_ROUTER_CONFIG._readme, ...rest };
  await mkdir(dirname(path), { recursive: true, mode: 0o700 });
  const tmp = `${path}.${process.pid}.tmp`;
  await writeFile(tmp, `${JSON.stringify(body, null, 2)}\n`, { mode: 0o600 });
  await rename(tmp, path);
  log.info("router", "route table written", { path });
  return path;
}

/**
 * Write the fully explained defaults, for somebody who wants to edit them.
 * @param {{env?: NodeJS.ProcessEnv, force?: boolean}} [options]
 */
export async function initRouterConfig({ env = process.env, force = false } = {}) {
  const path = routerConfigPath(env);
  if (!force) {
    try {
      await readFile(path, "utf8");
      return { written: false, path, reason: "it already exists" };
    } catch {
      // Not there, which is the case this is for.
    }
  }
  await writeRouterConfig({ ...DEFAULT_ROUTER_CONFIG }, { env });
  return { written: true, path, reason: null };
}
