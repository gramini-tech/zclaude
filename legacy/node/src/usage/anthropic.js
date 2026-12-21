// How much of an Anthropic account's quota is gone, and the token refresh that
// keeps that question answerable.
//
// The usage endpoint takes the same OAuth access token Claude Code uses and
// answers without touching the account's model quota — it budgets *requests*
// instead, so a 429 here means "you asked too often", not "you are out of
// Claude". That is why every answer is cached and a Retry-After is obeyed.
//
// Windows come back in two shapes. `five_hour` and `seven_day` are the classic
// pair, with `utilization` as a 0-100 percentage. The newer `limits` array
// carries the same windows as `kind: "session"` and `"weekly_all"`, plus
// per-model weekly limits (`"weekly_scoped"`, naming the model) with `percent`.
// Anthropic is moving to the array, and payloads with only the array exist, so
// the flat pair is preferred when present and the array fills in when not.

import { request } from "../http.js";
import { log } from "../logger.js";
import { forgetSecret, registerSecret } from "../redact.js";
import { resetTime } from "./when.js";

export const USAGE_URL = "https://api.anthropic.com/api/oauth/usage";
export const TOKEN_URL = "https://platform.claude.com/v1/oauth/token";
// Claude Code's public OAuth client. A refresh grant is bound to the client it
// was issued for, so this is not ours to choose.
export const OAUTH_CLIENT_ID = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
export const BETA_HEADER = "oauth-2025-04-20";
const DEFAULT_TIMEOUT_MS = 6000;
/** Refresh a little before expiry: a token that dies mid-request is a failure. */
export const EXPIRY_BUFFER_MS = 5 * 60 * 1000;

function retryAfterMs(headers) {
  const raw = headers?.get?.("retry-after");
  if (!raw) return null;
  const seconds = Number(String(raw).trim());
  return Number.isFinite(seconds) && seconds >= 0 ? seconds * 1000 : null;
}

/**
 * Ask the usage endpoint. Returns a tagged result rather than throwing, because
 * every caller here shows a row either way.
 * @param {string} accessToken
 * @param {{fetchImpl?: typeof fetch, signal?: AbortSignal, timeoutMs?: number}} [options]
 * @returns {Promise<{state: string, data?: object, retryAfterMs?: number, detail?: string}>}
 */
export async function fetchUsage(accessToken, { fetchImpl, signal, timeoutMs = DEFAULT_TIMEOUT_MS } = {}) {
  let response;
  try {
    response = await request({
      url: USAGE_URL,
      headers: { Authorization: `Bearer ${accessToken}`, "anthropic-beta": BETA_HEADER },
      timeoutMs,
      fetchImpl,
      signal,
    });
  } catch (error) {
    log.debug("usage", "usage request failed", { error });
    return { state: "offline", detail: error?.message };
  }
  if (response.ok && response.json) return { state: "ok", data: response.json };
  if (response.status === 401 || response.status === 403) return { state: "unauthorized" };
  if (response.status === 429) return { state: "throttled", retryAfterMs: retryAfterMs(response.headers) ?? 60_000 };
  return { state: "error", detail: `HTTP ${response.status}` };
}

function windowFrom(raw) {
  const pct = Number(raw?.utilization);
  if (!Number.isFinite(pct)) return null;
  return { pct, resetsAt: resetTime(raw?.resets_at) };
}

/**
 * Pay-as-you-go credit, which the endpoint calls `extra_usage`. Measured
 * against three real accounts: it is present but switched off on all of them,
 * so the enabled shape is read defensively.
 *
 * `decimal_places` beside `currency` is the usual way of saying the amounts are
 * in minor units, and it is what renders them; the alternative reading (that
 * they are already major units and this is display precision) gives the same
 * answer whenever it is 2 and the amount is small, so nothing here is ever
 * reported without the currency beside it.
 */
function creditsFrom(raw) {
  if (!raw || typeof raw !== "object") return null;
  // Number(null) is 0, which would turn "the endpoint sent nothing" into a
  // confident zero balance. Only an actual number counts as one.
  const numeric = (value) => (typeof value === "number" && Number.isFinite(value) ? value : null);
  const places = numeric(raw.decimal_places);
  const scale = 10 ** (places ?? 0);
  const amount = (value) => {
    const parsed = numeric(value);
    return parsed === null ? null : parsed / scale;
  };
  const limit = amount(raw.monthly_limit);
  const used = amount(raw.used_credits);
  return {
    enabled: raw.is_enabled === true,
    currency: typeof raw.currency === "string" ? raw.currency : null,
    limit,
    used,
    remaining: limit !== null && used !== null ? Math.max(0, limit - used) : null,
    pct: numeric(raw.utilization),
    spendLimitReached: raw.spend_limit_reached === true,
    // Why it is off. Switching it off yourself is not a thing worth reporting;
    // running out is.
    reason: typeof raw.disabled_reason === "string" ? raw.disabled_reason : null,
    userDisabled: raw.user_disabled === true,
  };
}

/** One entry of the `limits` array as a window, or null when it carries no number. */
function limitWindow(limit) {
  const pct = Number(limit?.percent);
  if (!limit || limit.percent === null || !Number.isFinite(pct)) return null;
  return { pct, resetsAt: resetTime(limit.resets_at), severity: severityOf(limit) };
}

/** normal, warning or critical, as the endpoint grades it. */
function severityOf(limit) {
  const severity = limit?.severity;
  return severity === "warning" || severity === "critical" ? severity : "normal";
}

/**
 * The endpoint's answer in the shape both surfaces render.
 * @param {object} data
 */
export function normaliseUsage(data) {
  const limits = Array.isArray(data?.limits) ? data.limits : [];
  const fiveHour = windowFrom(data?.five_hour) ?? limitWindow(limits.find((limit) => limit?.kind === "session"));
  const weekly = windowFrom(data?.seven_day) ?? limitWindow(limits.find((limit) => limit?.kind === "weekly_all"));
  const scoped = [];
  for (const limit of limits) {
    const name = limit?.scope?.model?.display_name;
    const window = limitWindow(limit);
    if (typeof name !== "string" || !window) continue;
    scoped.push({ name, ...window });
  }
  const credits = creditsFrom(data?.extra_usage);
  if (!fiveHour && !weekly && scoped.length === 0) return null;
  return { fiveHour, weekly, scoped, credits };
}

/** Whether this credential needs a refresh before it can be used. */
export function needsRefresh(blob, now = Date.now()) {
  const expiresAt = Number(blob?.claudeAiOauth?.expiresAt);
  if (!Number.isFinite(expiresAt)) return true;
  return now + EXPIRY_BUFFER_MS >= expiresAt;
}

/**
 * Exchange the refresh token for a new access token.
 *
 * The response may carry a *new* refresh token, and the old one stops working
 * the moment it does. The rotated blob is returned whole so the caller can
 * persist it before anything else happens; dropping it here would strand the
 * account. `invalid_grant` is the server saying this lineage is finished, which
 * is permanent and must not be retried.
 *
 * @param {object} blob the parsed credential
 * @param {{fetchImpl?: typeof fetch, signal?: AbortSignal, timeoutMs?: number, now?: number}} [options]
 * @returns {Promise<{state: "ok"|"dead"|"transient", blob?: object, rotated?: boolean, detail?: string}>}
 */
export async function refreshCredential(blob, { fetchImpl, signal, timeoutMs = 10_000, now = Date.now() } = {}) {
  const oauth = blob?.claudeAiOauth;
  const refreshToken = typeof oauth?.refreshToken === "string" ? oauth.refreshToken : "";
  if (!refreshToken) return { state: "dead", detail: "no refresh token stored" };
  registerSecret(refreshToken);

  let response;
  try {
    response = await request({
      method: "POST",
      url: TOKEN_URL,
      body: { grant_type: "refresh_token", refresh_token: refreshToken, client_id: OAUTH_CLIENT_ID },
      timeoutMs,
      fetchImpl,
      signal,
    });
  } catch (error) {
    log.warn("usage", "token refresh failed", { error });
    return { state: "transient", detail: error?.message };
  }
  if (!response.ok) return refusal(response);
  const payload = response.json ?? {};
  if (typeof payload.access_token !== "string")
    return { state: "transient", detail: "no access token in the response" };
  const rotated = typeof payload.refresh_token === "string" && payload.refresh_token !== refreshToken;
  // The server retired the old refresh token with this answer, so it can no
  // longer be used and is no longer worth redacting: a long-lived router's set
  // would otherwise grow with every renewal. The new one is registered by
  // applyGrant.
  if (rotated) forgetSecret(refreshToken);
  const next = applyGrant(oauth, payload, { now, rotated });
  log.info("usage", "token refreshed", { rotated, expiresInS: Number(payload.expires_in) || null });
  return { state: "ok", blob: { ...blob, claudeAiOauth: next }, rotated };
}

/**
 * Permanent only when the server names the grant as the problem. Anything
 * ambiguous stays transient: a wrong "dead" verdict retires a live login.
 * @returns {{state: "dead"|"transient", detail: string}}
 */
function refusal(response) {
  const reason = typeof response.json?.error === "string" ? response.json.error : null;
  if (reason === "invalid_grant" && [400, 401, 403].includes(response.status)) {
    return { state: "dead", detail: reason };
  }
  return { state: "transient", detail: reason ?? `HTTP ${response.status}` };
}

function applyGrant(oauth, payload, { now, rotated }) {
  registerSecret(payload.access_token);
  if (rotated) registerSecret(payload.refresh_token);
  const expiresIn = Number(payload.expires_in);
  return {
    ...oauth,
    accessToken: payload.access_token,
    ...(Number.isFinite(expiresIn) && { expiresAt: now + expiresIn * 1000 }),
    ...(rotated && { refreshToken: payload.refresh_token }),
    ...(typeof payload.scope === "string" && { scopes: payload.scope.split(" ") }),
  };
}
