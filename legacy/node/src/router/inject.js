// What a routed session is given, in one place: the launch through Node
// (cli.js maybeRoute) and the launch table the shim reads (launch-build.js)
// both build it here, so the two paths cannot drift apart.

import { timingSafeEqual } from "node:crypto";

import { claudeSettingsTiers } from "../claude-settings.js";

/** The header a session carries the router's admission token in (router/server.js reads it). */
export const ROUTER_TOKEN_HEADER = "x-zclaude-token";

/**
 * Constant-time, and length-safe: a mismatch must not be a length oracle.
 * The one comparison of a secret the router is given (its admission token and
 * the control page's bearer and CSRF tokens).
 */
export function tokenMatches(given, expected) {
  if (typeof given !== "string" || typeof expected !== "string") return false;
  const a = Buffer.from(given);
  const b = Buffer.from(expected);
  return a.length === b.length && timingSafeEqual(a, b);
}

/**
 * The custom headers the person already sends, from the environment and their
 * own user settings, kept and passed on beside the router's.
 * @param {NodeJS.ProcessEnv} env
 * @param {string} [cwd]
 */
export async function ownCustomHeaders(env, cwd = process.cwd()) {
  const tiers = await claudeSettingsTiers({ env: { ...env, CLAUDE_CONFIG_DIR: "" }, cwd }).catch(() => []);
  const fromSettings = tiers.find((tier) => tier.tier === "user")?.block?.ANTHROPIC_CUSTOM_HEADERS;
  return [env.ANTHROPIC_CUSTOM_HEADERS, fromSettings]
    .filter((value) => typeof value === "string" && value.trim())
    .flatMap((value) => value.split("\n"))
    .map((line) => line.trim())
    .filter(Boolean)
    .filter((line, index, all) => all.indexOf(line) === index);
}

/**
 * The variables a session routed through `url` is started with.
 * @param {{url: string, token: string, profile: string, own?: string[]}} args
 */
export function routingInject({ url, token, profile, own = [] }) {
  const ours = [`${ROUTER_TOKEN_HEADER}: ${token}`, `x-zclaude-profile: ${profile}`];
  return {
    ANTHROPIC_BASE_URL: url,
    ANTHROPIC_CUSTOM_HEADERS: [...own.filter((line) => !/^x-zclaude-/iu.test(line)), ...ours].join("\n"),
    ZCLAUDE_ROUTER: String(new URL(url).port),
    ENABLE_TOOL_SEARCH: "true",
  };
}
