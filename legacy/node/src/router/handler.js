// One request, end to end.
//
// Orchestration only: no `fs`, no `node:http`, no `fetch`. Everything that
// touches the world arrives in `deps`, which is what lets the whole lifecycle
// be tested against a fake request and a collecting response with no sockets.
//
// The shape of the file is the design. There is exactly one `res.writeHead`,
// in `commit`, and it is the moment after which nothing can be retried: the
// account is chosen, the bytes are the upstream's, and a failure from there on
// is a truncated stream rather than a failover. Every decision therefore
// happens above it. If a second `writeHead` ever appears here, mid-stream
// failover has been introduced by accident and the failure mode is duplicated
// or contradictory output in somebody's terminal.
//
// The request body is held in memory until that moment for the same reason. It
// is not held for the rewrite, which could be done once; it is held because a
// 401 or a quota 429 from the first account has to be replayable against the
// second, and Node hands you a request body exactly once.

import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { setTimeout as sleep } from "node:timers/promises";

import { log } from "../logger.js";
import { rewriteBody, serializeBody } from "./body.js";
import { classifyRequest } from "./classify.js";
import { cacheTtlOf } from "./affinity.js";
import { errorBody, holdFor } from "./hold.js";
import { downstreamHeaders, upstreamHeaders } from "./headers.js";
import { classifyFailure, readQuotaHeaders } from "./retry.js";
import { createUsageTap, readWholeUsage } from "./sse.js";
import { candidatesFor } from "./table.js";
import { forward, urlFor } from "./upstream.js";

/** Past this, a request is refused rather than buffered. */
export const DEFAULT_BODY_CAP = 67_108_864;
/** How many targets are tried before giving up on a request. */
const MAX_TARGETS = 4;

/**
 * Read the whole body, refusing one that will not fit.
 *
 * @returns {Promise<{buffer: Buffer | null, tooLarge: boolean}>}
 */
export async function readBody(req, cap = DEFAULT_BODY_CAP) {
  const chunks = [];
  let size = 0;
  for await (const chunk of req) {
    size += chunk.length;
    if (size > cap) return { buffer: null, tooLarge: true };
    chunks.push(chunk);
  }
  return { buffer: Buffer.concat(chunks), tooLarge: false };
}

/** An Anthropic-shaped error, which is the only shape the client knows. */
function fail(res, { status, type, message, extra = {} }) {
  res.writeHead(status, { "content-type": "application/json", ...extra });
  res.end(errorBody(type, message));
}

/**
 * One attempt against one target, up to but not including any commitment.
 *
 * Everything this returns is a decision, never a side effect on the response.
 * Keeping it that way is what lets the caller hold the single `writeHead`.
 */
async function attemptOnce({ target, request, parsed, buffer, req, path, deps, sameTargetAttempts }) {
  const { now } = deps;
  const token = await deps.tokens.tokenFor(target, { now: now(), signal: deps.clientGone });
  if (token.state !== "ok") {
    return {
      action: "next",
      upstream: { status: 0, headers: new Headers() },
      decision: {
        action: "next-target",
        penalise: false,
        penaltyMs: null,
        waitMs: 0,
        why: token.detail ?? token.state,
      },
    };
  }

  const resolved = target.kind === "zai" ? await resolveModel(target, deps, request) : null;
  const { body: next, changes } = parsed
    ? rewriteBody(parsed, target, { resolvedModel: resolved, normalized: request.normalized })
    : { body: null, changes: [] };
  // A rewrite that changed nothing sends the bytes the client sent, so the
  // common case (an Anthropic account, same model) never re-serialises the body.
  const sending =
    next && changes.length > 0 ? serializeBody(next) : { text: buffer.toString("utf8"), bytes: buffer.length };

  const upstream = await forward({
    url: urlFor(target, path, deps.bases),
    method: req.method ?? "POST",
    headers: upstreamHeaders({
      incoming: req.headers,
      target,
      token: token.value,
      betas: request.betas,
      oneMillion: request.oneMillion,
      thinkingBound: Boolean(next?.thinking?.block_binding),
      bodyBytes: sending.bytes,
      allowBetas: target.betas,
    }),
    // A GET or HEAD has no body (Claude Code's HEAD /api/hello at start), and
    // fetch refuses one that carries any.
    body: ["GET", "HEAD"].includes(String(req.method ?? "POST").toUpperCase()) ? null : sending.text,
    signal: deps.clientGone,
    timeoutMs: deps.config.limits.upstreamTimeoutMs,
    fetchImpl: deps.fetchImpl,
  });

  if (deps.clientGone?.aborted) return { action: "aborted", upstream, decision: null, resolved };

  // Free telemetry: these arrive on every subscription response, so the usage
  // endpoint becomes a fallback rather than the only source.
  await observeQuota({ target, upstream, req, deps });

  const general = () =>
    classifyFailure({
      status: upstream.status,
      headers: upstream.headers,
      bodyText: upstream.text ?? "",
      error: upstream.error,
      sameTargetAttempts,
      burst: deps.config.burst,
      now: now(),
    });
  const decision =
    alternateDecision(target, upstream) ??
    sessionDecision(target, upstream, request.sessionProfile, general) ??
    general();
  const action = decision.action === "serve" || decision.action === "surface" ? decision.action : "next";
  return { action, upstream, decision, resolved };
}

/**
 * File the quota headers a response carried under the account that answered.
 * A session request carries its own login, so its readings belong to the
 * profile the session started on, which the session names in a header.
 */
async function observeQuota({ target, upstream, req, deps }) {
  const quota = readQuotaHeaders(upstream.headers, deps.now());
  if (!quota) return;
  const owner = target.kind === "session" ? await deps.recordForProfile?.(sessionProfile(req)) : target.record;
  if (!owner?.name) return;
  // Into the selector first, synchronously, so the next request is chosen on
  // this reading; then into the shared cache for every other reader.
  deps.selector?.observe?.(owner.name, quota);
  deps.observeUsage?.(owner, quota, { env: deps.env, now: deps.now() })?.catch?.(() => {});
}

/**
 * What an error reply said, short enough for the ledger: Anthropic's error
 * type and message, or the first characters of whatever came back. The 400s
 * of 19 Dec 2026 could not be explained because nothing kept this.
 */
/**
 * What the move watch (moves.js) adds to a ledger row: `crossOrg` when the
 * request went to an account in another organization than the session's own,
 * `moved` on the first such request, and how many thinking blocks Anthropic
 * dropped.
 */
function moveFields(deps, row, { status, error, dropped }) {
  const seen = deps.moves?.note({ session: row.session, account: row.account, status, error, dropped });
  return {
    ...(seen?.crossOrg && { crossOrg: true }),
    ...(seen?.moved && { moved: true }),
    ...(dropped > 0 && { dropped }),
  };
}

/** The ledger's error field for a reply that was not streamed: its summary when it failed. */
const errorOf = (status, text) => (status >= 400 ? errorSummary(text) : null);

export function errorSummary(text) {
  const raw = String(text ?? "");
  try {
    const { error } = JSON.parse(raw);
    if (error?.message) return `${error.type ?? "error"}: ${String(error.message).slice(0, 280)}`;
  } catch {
    // not JSON: the text itself
  }
  return raw.slice(0, 300) || null;
}

/** The profile a session says it started on (`x-zclaude-profile`), or null. */
function sessionProfile(req) {
  const value = req.headers?.["x-zclaude-profile"];
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

/**
 * An alternate (an endpoint, a Z.ai model) that cannot answer moves the
 * request on rather than surfacing its error: the session's own login is
 * further down the chain and can. A server that did not answer at all sits
 * out for a minute, so the requests behind this one do not each wait on it;
 * a refusal of this request (too long, a field it does not take) says nothing
 * about the next one.
 */
function alternateDecision(target, upstream) {
  const answered = upstream.status >= 200 && upstream.status < 300 && !upstream.error;
  const alternate = target.kind === "endpoint" || target.kind === "zai";
  // A Z.ai 429 keeps its own handling: quota versus pacing is worth telling apart.
  if (!alternate || answered || (target.kind === "zai" && upstream.status === 429)) return null;
  const unreachable = Boolean(upstream.error) || upstream.status >= 500;
  const why = upstream.error
    ? `could not be reached (${upstream.error.message})`
    : `answered ${upstream.status}${upstream.text ? `: ${String(upstream.text).slice(0, 160)}` : ""}`;
  return {
    action: "next-target",
    penalise: unreachable,
    penaltyMs: unreachable ? 60_000 : null,
    waitMs: 0,
    why,
  };
}

/**
 * A session's own login refused. 401 and 403 are its own credential, so the
 * answer goes back to it as Anthropic gave it, never retried with another
 * credential. A 429 is its account's limit: paced, it is retried on the same
 * login; spent, the account it started on (never the shared session target,
 * which every session uses) sits out until its window resets, and the request
 * moves on, where selection puts the session's slot on the account with most
 * room. A session that names no profile has nothing to sit out, so its 429
 * goes back to it. Anything else (unreachable, 5xx) keeps the ordinary handling.
 * @param {object} target
 * @param {object} upstream
 * @param {string | null} own the profile the session started on
 * @param {() => object} general the ordinary classification
 */
function sessionDecision(target, upstream, own, general) {
  if (target.kind !== "session" || upstream.error || ![401, 403, 429].includes(upstream.status)) return null;
  if (own && upstream.status === 429) {
    const decided = general();
    if (decided.action === "retry-same") return decided;
    if (decided.action === "next-target") return { ...decided, subject: own, why: `${own}: ${decided.why}` };
  }
  return {
    action: "surface",
    penalise: false,
    penaltyMs: null,
    waitMs: 0,
    why: `the session's own login answered ${upstream.status}`,
  };
}

/**
 * Work through the chain until something answers or nothing is left.
 *
 * Returns what to do, never doing it: the caller owns the response.
 */
async function runAttempts({ first, request, parsed, buffer, req, path, deps, pick }) {
  const excluded = new Set();
  /** Why each target said no, kept for the 503 rather than thrown away. */
  const refusals = [];
  let target = first;
  let index = 0;
  let sameTargetAttempts = 0;

  while (target && index < MAX_TARGETS) {
    const answer = await attemptOnce({ target, request, parsed, buffer, req, path, deps, sameTargetAttempts });
    if (answer.action !== "next") return { ...answer, target, attemptIndex: index };

    const { decision } = answer;
    if (decision.penalise) {
      // `subject` names the account behind a shared target (a session's own
      // login), which is what sits out; the target itself stays open to every
      // other session.
      deps.selector.penalise(decision.subject ?? target.record?.name ?? target.name, {
        untilMs: decision.penaltyMs,
        why: decision.why,
        now: deps.now(),
        // A model's own limit benches the account for this class only.
        klass: decision.scope === "model" ? request.klass : null,
      });
      deps.affinity?.release(request);
    }
    if (decision.action === "retry-same") {
      sameTargetAttempts += 1;
      if (decision.waitMs > 0) await (deps.waitImpl ?? sleep)(decision.waitMs);
      // A 401 means the token died between being read and being used, which is
      // expected here: re-read it rather than blaming the account.
      if (answer.upstream.status === 401 || answer.upstream.status === 403) deps.tokens.invalidate(target);
      continue;
    }

    const name = target.record?.name ?? target.name;
    // Named at info, because a request that ends up exhausted is otherwise a
    // 503 with nothing anywhere saying which target refused it or why, and
    // that is an hour of somebody's evening.
    log.info("router", "target refused; moving on", {
      target: name,
      why: decision.why,
      status: answer.upstream.status,
    });
    refusals.push(`${name}: ${decision.why}`);
    excluded.add(name);
    index += 1;
    sameTargetAttempts = 0;
    ({ target } = await pick(excluded));
  }
  return { action: "exhausted", target: null, attemptIndex: index, refusals };
}

/**
 * Claude Code's auto mode asks a model whether each tool call may run: a
 * small, tool-free, sonnet-class request whose system prompt opens "You are a
 * security monitor for autonomous…" (captured from Claude Code 2.1.353). By
 * shape it is ideal alternate work, which is exactly why it is recognised: a
 * permission decision is never handed to a model the person did not choose
 * for it. It goes to Anthropic, on the session's own login in sticky mode.
 */
const PERMISSION_CHECK = /\bsecurity monitor for autonomous\b/iu;

/**
 * The other sign of a command check: Claude Code adds `"fallback_check":1` to
 * the JSON in `metadata.user_id` on its own classifier requests when auto
 * mode's server check does not reach the session (gateway protocol,
 * "fallback_check in metadata.user_id"). The phrase above misses some of them
 * (34 of 45 in a quarter hour on 20 Dec, held on Claude only by affinity).
 */
function fallbackCheck(parsed) {
  const id = parsed?.metadata?.user_id;
  if (typeof id !== "string" || !id.includes("fallback_check")) return false;
  try {
    const value = JSON.parse(id)?.fallback_check;
    return value === 1 || value === true;
  } catch {
    return false;
  }
}
/** Where a permission check goes, whatever the table says. */
const PERMISSION_ROUTE = Object.freeze([Object.freeze({ name: "session", kind: "session" })]);

/**
 * Auto mode's server-side check rides on ordinary requests (the `safeguards`
 * body field with the `dangerous-tool-use-*` beta; the verdict comes back as
 * the response's `safeguard_results`). It does not decide where a request
 * goes: a request the table gives a helper still goes there, the helper gets
 * it without the field (body.js), and with no verdict in the reply Claude
 * Code asks its own classifier, the PERMISSION_CHECK request above, which
 * goes to Claude. So the work runs where the table says and only the command
 * check reaches Claude. Claude Code keeps that fallback until 16 Feb 2027
 * (gateway protocol, "Feature pass-through"). Rows mark both halves, so the
 * ledger shows the helper turns sent unchecked and the checks that followed.
 */
const AUTO_MODE_BETA = /^dangerous-tool-use-/u;
const HELPER_KINDS = new Set(["zai", "endpoint"]);

/**
 * Request bytes per token, for the size estimate only an endpoint's context
 * check reads. The bytes counted are the body the endpoint would be sent:
 * Claude Code's thinking blocks, their signatures and its tool announcements
 * never reach a local server, and in a long conversation they are most of the
 * body (a 730 KB sonnet request was judged at 262k tokens against 131k). Measured on 19 Dec 2026 with a local server's own tokenizer
 * (vLLM's /tokenize, Qwen3.6) over two Claude Code 2.1 bodies taken whole:
 * messages 3.85, tools 4.06 to 4.17, system 4.25 bytes per token. 3.7 sits
 * just under the densest part, so the estimate stays a ceiling. Bytes over
 * three, the earlier figure, guessed 30% high and turned away requests the
 * server had room for. A guess low costs one quick 400 from the server, which
 * moves the request on to the next target without a penalty.
 */
const BYTES_PER_TOKEN = 3.7;
/** The target shape whose body the size estimate measures: any endpoint's, since all get the same subset. */
const ENDPOINT_SHAPE = Object.freeze({ name: "endpoint", kind: "endpoint", model: null });

/**
 * The request as selection sees it: its class, and what an endpoint needs to
 * know to be offered it at all.
 */
function describeRequest(parsed, buffer, req) {
  const base = classifyRequest(parsed, { betas: req.headers["anthropic-beta"] });
  // Worked out once, and only when an endpoint is weighed: the adaptation and
  // its serialization cost a few milliseconds on a large body, which no
  // request bound for Anthropic or Z.ai should pay.
  let promptTokens = null;
  const endpointPrompt = () => {
    if (promptTokens !== null) return promptTokens;
    const sent = parsed && typeof parsed === "object" ? rewriteBody(parsed, ENDPOINT_SHAPE).body : null;
    const bytes = sent ? serializeBody(sent).bytes : buffer.length;
    promptTokens = Math.ceil(bytes / BYTES_PER_TOKEN);
    return promptTokens;
  };
  return {
    ...base,
    permissionCheck: PERMISSION_CHECK.test(base.systemText ?? "") || fallbackCheck(parsed),
    autoModeCheck: Object.hasOwn(parsed ?? {}, "safeguards") || base.betas.some((beta) => AUTO_MODE_BETA.test(beta)),
    needsTools: Array.isArray(parsed?.tools) && parsed.tools.length > 0,
    sessionProfile: sessionProfile(req),
    promptTokens: endpointPrompt,
    maxTokens: Number.isSafeInteger(parsed?.max_tokens) ? parsed.max_tokens : 0,
    cacheTtlMs: cacheTtlOf(parsed),
  };
}

/**
 * The `/v1/messages` lifecycle.
 *
 * @param {{req: object, res: object, path: string, deps: object}} input
 */
export async function handleMessages({ req, res, path, deps: given }) {
  // Normalised once, here, so every function below reads the same clock. A
  // default applied locally and not written back left `deps.now` undefined in
  // the helpers, which is the kind of bug that only shows up over a socket.
  const deps = { ...given, now: given.now ?? Date.now };
  const { config, selector, ledger, now } = deps;
  const startedAt = now();

  const { buffer, tooLarge } = await readBody(req, config.limits.bodyBytes);
  if (tooLarge) {
    const message = `the request body is larger than ${config.limits.bodyBytes} bytes`;
    fail(res, { status: 413, type: "invalid_request_error", message });
    return;
  }

  // A body that will not parse is forwarded as it arrived rather than refused.
  // A router that rejects what the upstream would have accepted is worse than
  // no router.
  let parsed = null;
  try {
    parsed = JSON.parse(buffer.toString("utf8"));
  } catch {
    log.debug("router", "body did not parse; forwarding it unchanged", { bytes: buffer.length });
  }

  const request = describeRequest(parsed, buffer, req);
  const candidates = request.permissionCheck ? PERMISSION_ROUTE : candidatesFor(config, request.klass).targets;
  const preferred = deps.affinity?.get(request) ?? null;
  const pick = (excluded = new Set()) =>
    selector.choose({
      candidates,
      klass: request.klass,
      now: now(),
      excluded,
      prefer: preferred,
      request,
      anthropic: config.anthropic,
    });

  let first = (await pick()).target;
  if (!first) {
    // Nothing in the chain can take it. Wait for something to come back, then
    // fail with a real status code rather than a stream nobody asked for.
    const held = await holdFor({
      tryChoose: () => pick(),
      ceilingMs: config.hold.enabled ? config.hold.ceilingMs : 0,
      pollMs: config.hold.pollMs,
      now,
      waitImpl: deps.waitImpl,
      signal: deps.clientGone,
    });
    if (held.outcome === "aborted") return;
    if (held.outcome !== "served") {
      ledger?.record({ at: startedAt, klass: request.klass, target: null, status: 429, ms: now() - startedAt });
      fail(res, {
        status: 429,
        type: "rate_limit_error",
        message: "every account for this class of model is spent",
        extra: { "retry-after": String(Math.ceil((held.retryAfterMs ?? 60_000) / 1000)) },
      });
      return;
    }
    first = held.target;
  }

  const outcome = await runAttempts({ first, request, parsed, buffer, req, path, deps, pick });
  if (outcome.action === "aborted") return;
  if (outcome.action === "exhausted") {
    const why = outcome.refusals?.join("; ") || "no target in this class's chain could be reached";
    log.warn("router", "every target refused", { klass: request.klass, why });
    ledger?.record({
      at: startedAt,
      klass: request.klass,
      target: null,
      status: 503,
      ms: now() - startedAt,
      error: why,
    });
    fail(res, {
      status: 503,
      type: "api_error",
      message: `every target for ${request.klass} refused this request (${why})`,
    });
    return;
  }
  await commit({
    res,
    answer: outcome,
    target: outcome.target,
    request,
    deps,
    startedAt,
    attemptIndex: outcome.attemptIndex,
  });
}

/** Resolve a Z.ai target's selector against what the provider currently has. */
async function resolveModel(target, deps, request) {
  try {
    const list = await deps.catalogue.list({ provider: "zai", env: deps.env, now: deps.now() });
    const { id, detail } = deps.catalogue.resolve(target.model, list);
    if (detail) log.info("router", "model selector resolved with a note", { selector: target.model, detail });
    return id;
  } catch (error) {
    log.warn("router", "model catalogue unavailable; using the selector as written", { error });
    return typeof target.model === "string" && target.model.startsWith("latest") ? request.normalized : target.model;
  }
}

/**
 * Which account or key actually answered, as against which table entry chose it.
 *
 * With `profile: "auto"` the entry is called something like "any", which says
 * nothing about where the request went. Named the same way for both kinds of
 * target so one log line reads the same however it was routed.
 */
/**
 * The Anthropic account a request was served on, or null for an alternate: the
 * session's own profile for its own login, the injected account otherwise.
 */
function accountServed(target, request) {
  if (target.kind === "session") return request.sessionProfile ?? null;
  if (target.kind === "anthropic") return target.record?.name ?? null;
  return null;
}

/** The fields every ledger row of an answered request carries. */
function ledgerRow({ startedAt, request, target, via, attemptIndex }) {
  return {
    at: startedAt,
    klass: request.klass,
    target: target.name,
    via,
    // How many targets this took. One is the ordinary case; more means the
    // chain moved, and without recording it a rotation leaves no trace
    // anybody can look at afterwards.
    attempts: attemptIndex + 1,
    // What kind of place answered (session, anthropic, endpoint, zai): the
    // serving view tells an account from an alternate by this, never by name.
    kind: target.kind ?? null,
    session: request.sessionProfile ?? null,
    account: accountServed(target, request),
    // Auto mode, as above: a command check sent to Claude, or a helper turn sent without the server's check.
    ...(request.permissionCheck && { commandCheck: true }),
    ...(request.autoModeCheck && HELPER_KINDS.has(target.kind) && { unchecked: true }),
  };
}

function whoAnswered(target) {
  if (target.kind === "zai") return target.zaiProfile ?? "zai";
  if (target.kind === "endpoint") return target.name;
  if (target.kind === "session") return "own login";
  return target.record?.name ?? target.profile ?? null;
}

/**
 * Keep the conversation where its cache now is: an account, the session's own
 * login, an endpoint, a GLM model. Named as selection names it, so the next
 * request's preference finds it. Rebinding on every answer is what slides the
 * window, as each cache read restarts the cache's own lifetime.
 */
function bindConversation({ request, target, upstream, deps }) {
  if (upstream.status < 200 || upstream.status >= 300) return;
  deps.affinity?.bind(request, target.record?.name ?? target.name, deps.now(), request.cacheTtlMs);
}

/**
 * The one place a response is committed.
 *
 * After `writeHead` the account is fixed and nothing can be retried, which is
 * why every decision is above this line. Keep it that way.
 */
/** A reply that came whole (an error, or a non-streamed answer): sent on, and recorded. */
function commitWhole({ res, answer, target, request, deps, startedAt, attemptIndex, via }) {
  const { upstream } = answer;
  const { now = Date.now, ledger } = deps;
  const text = upstream.text ?? "";
  res.end(text);
  const read = readWholeUsage(text);
  const row = ledgerRow({ startedAt, request, target, via, attemptIndex });
  const error = errorOf(upstream.status, text);
  ledger?.record({
    ...row,
    model: read?.model ?? answer.resolved ?? request.normalized,
    status: upstream.status,
    ms: now() - startedAt,
    usage: read?.usage,
    error,
    ...moveFields(deps, row, { status: upstream.status, error, dropped: read?.dropped ?? 0 }),
  });
}

async function commit({ res, answer, target, request, deps, startedAt, attemptIndex }) {
  const { upstream } = answer;
  const { now = Date.now, ledger } = deps;
  // With `profile: "auto"` the table entry is "any", which says nothing about
  // where the request went. The account is the interesting half.
  const via = whoAnswered(target);
  const headers = downstreamHeaders(upstream.headers, {
    target: via && via !== target.name ? `${target.name}/${via}` : target.name,
    klass: request.klass,
    model: answer.resolved ?? request.normalized,
    attempt: attemptIndex + 1,
  });

  // ---- the point of no return ----
  res.writeHead(upstream.status, headers);
  bindConversation({ request, target, upstream, deps });

  if (!upstream.body) {
    commitWhole({ res, answer, target, request, deps, startedAt, attemptIndex, via });
    return;
  }

  const tap = createUsageTap();
  try {
    // `Readable.from` over the web stream's async iterator: `Readable.fromWeb`
    // is still marked experimental on the Node 20 floor this package supports.
    await pipeline(Readable.from(upstream.body), tap.stream, res);
  } catch (error) {
    // A failure after the first byte is a truncated stream, never a failover.
    log.warn("router", "stream failed after it was committed", { target: target.name, error });
  } finally {
    const seen = tap.result();
    // A stream that answered and never said what it cost is unknown, never
    // zero: zeros would read as free turns in every report built on the
    // ledger. Said once per stream with the first line, so a new upstream
    // format is visible the first time it arrives.
    const usageKnown = seen.usageSeen || upstream.status >= 300;
    if (!usageKnown) {
      log.warn("router", "a stream carried no usage event", { target: target.name, sample: seen.sample });
    }
    // An aborted stream still billed what it produced, so this runs on that
    // path too. Skipping it is how an account drifts out of step with reality
    // after somebody hits escape ten times.
    const row = ledgerRow({ startedAt, request, target, via, attemptIndex });
    const error = seen.sawError ? seen.errorDetail : null;
    ledger?.record({
      ...row,
      model: seen.model ?? answer.resolved ?? request.normalized,
      status: upstream.status,
      ms: now() - startedAt,
      usage: usageKnown ? seen.usage : null,
      bytes: seen.bytes,
      error,
      ...moveFields(deps, row, { status: upstream.status, error, dropped: seen.dropped }),
    });
  }
}
