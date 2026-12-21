// What changes in a request body on the way to an upstream, and what does not.
//
// Pure, and it never mutates its input: the retry loop re-derives from the body
// it parsed once, so a transform that edited in place would make the second
// attempt a transform of the first.
//
// The list of things deliberately left alone is as important as the list of
// things changed:
//
//   system        never touched, on any path. The Claude Code prefix is part of
//                 what makes subscription traffic legitimate.
//   max_tokens    never clamped by default. Silently shortening a response is
//                 how a truncated-output bug report arrives three weeks later
//                 with no way to connect it to anything.
//   cache_control never stripped for Anthropic. Worth its own test, because
//                 "same function, strip it everywhere" is exactly the kind of
//                 simplification applied later by somebody in a hurry.

/** Blocks the Messages API allows a cache breakpoint on. */
const CACHEABLE = Object.freeze(["system", "tools", "messages"]);

/**
 * A copy with every `cache_control` removed.
 *
 * Z.ai accepts the field and reports `cache_read: 0` regardless, so leaving it
 * is nearly free. Stripped anyway for three reasons, in increasing weight: the
 * bodies get smaller, since a breakpoint sits on every system block and every
 * tool; a shim that validates the four-breakpoint limit could refuse a body
 * Anthropic accepts; and with the field gone there is no ambiguity in the
 * accounting about whether a zero cache read was a miss or an unsupported
 * feature.
 *
 * Walks only the three places the API allows them. A generic deep walk over a
 * body that can carry tens of megabytes of base64 images is a CPU problem on
 * every request, for an answer three shallow loops already give.
 */
export function stripCacheControl(body) {
  if (!body || typeof body !== "object") return body;
  const without = (entry) => {
    if (!entry || typeof entry !== "object" || !Object.hasOwn(entry, "cache_control")) return entry;
    const rest = { ...entry };
    delete rest.cache_control;
    return rest;
  };
  const next = { ...body };
  for (const key of CACHEABLE) {
    if (!Array.isArray(next[key])) continue;
    next[key] = next[key].map((entry) => {
      const cleaned = without(entry);
      if (!Array.isArray(cleaned?.content)) return cleaned;
      return { ...cleaned, content: cleaned.content.map((block) => without(block)) };
    });
  }
  return next;
}

/** A copy with `metadata` removed. */
export function stripMetadata(body) {
  if (!body || typeof body !== "object" || !Object.hasOwn(body, "metadata")) return body;
  const rest = { ...body };
  delete rest.metadata;
  return rest;
}

/** Top-level fields of Claude Code's requests that a plain Messages server does not take. */
const ANTHROPIC_ONLY_FIELDS = Object.freeze(["context_management", "output_config", "thinking"]);
/** Content blocks that only Anthropic understands: tools announced mid-conversation, and its thinking. */
const ANTHROPIC_ONLY_BLOCKS = new Set(["tool_addition", "thinking", "redacted_thinking"]);

const blocksOf = (content) => (Array.isArray(content) ? content : [{ type: "text", text: String(content ?? "") }]);

/**
 * A Claude Code request reduced to the Messages subset a server such as vLLM
 * validates against (Claude Code 2.1.353 sends more, which vLLM 0.19 refuses).
 *
 * - `role: "system"` messages mid-conversation become text at the end of the
 *   next user turn (after its tool results, which a chat-shaped server needs
 *   straight after the tool calls), marked as a system reminder; a trailing
 *   one joins the last user turn.
 * - `tool_addition` and `thinking` blocks go: the tools themselves are in
 *   `tools`, and another model cannot use Claude's thinking or its signature.
 * - `context_management`, `output_config` and `thinking` go, as does any tool
 *   without an input schema (a server-side tool a local model cannot run).
 * @param {object} body
 */
export function adaptForEndpoint(body) {
  const out = { ...body };
  for (const field of ANTHROPIC_ONLY_FIELDS) delete out[field];
  if (Array.isArray(out.tools)) out.tools = out.tools.filter((tool) => tool && typeof tool.input_schema === "object");
  if (Array.isArray(out.tools) && out.tools.length === 0) delete out.tools;
  const messages = [];
  let pending = [];
  const given = Array.isArray(body.messages) ? body.messages : [];
  for (const message of given) {
    if (message?.role === "system") {
      const text = blocksOf(message.content)
        .filter((block) => block?.type === "text" && block.text)
        .map((block) => block.text)
        .join("\n");
      if (text) pending.push({ type: "text", text: `<system-reminder>\n${text}\n</system-reminder>` });
      continue;
    }
    const content = blocksOf(message.content).filter((block) => !ANTHROPIC_ONLY_BLOCKS.has(block?.type));
    if (message.role === "user" && pending.length > 0) {
      messages.push({ ...message, content: [...content, ...pending] });
      pending = [];
      continue;
    }
    if (content.length > 0) messages.push({ ...message, content });
  }
  if (pending.length > 0) {
    const last = messages.at(-1);
    if (last?.role === "user") last.content = [...last.content, ...pending];
    else messages.push({ role: "user", content: pending });
  }
  out.messages = messages;
  return out;
}

/**
 * Which model id actually goes on the wire.
 *
 * A Z.ai target must name one, because the shim will not guess. An Anthropic
 * target keeps what was asked for, minus the `[1m]` marker, unless the table
 * deliberately overrides it.
 */
function modelFor(target, { resolvedModel, normalized, current }) {
  if (target?.kind === "endpoint") return target.model;
  const wanted = target?.kind === "zai" ? resolvedModel : (resolvedModel ?? target?.model ?? null);
  const sent = wanted ?? normalized ?? current;
  return typeof sent === "string" && sent ? sent : null;
}

/**
 * The body to send upstream, and a note of what changed.
 *
 * The model is the only field rewritten, because it is the only field in an
 * Anthropic Messages body that names a model. The `[1m]` suffix never leaves
 * here: it is a Claude Code marker rather than an API id, and the header layer
 * turns it into the beta that actually means it.
 *
 * @param {object} body the parsed request
 * @param {{name: string, kind: string, model?: string | null, stripCacheControl?: boolean, stripMetadata?: boolean}} target
 * @param {{resolvedModel?: string | null, normalized?: string}} [options]
 * @returns {{body: object, changes: string[]}}
 */
export function rewriteBody(body, target, { resolvedModel = null, normalized = "" } = {}) {
  const changes = [];
  if (!body || typeof body !== "object") return { body, changes };

  let next = { ...body };

  const sent = modelFor(target, { resolvedModel, normalized, current: next.model });
  if (sent !== null && sent !== next.model) {
    next.model = sent;
    changes.push(`model ${body.model} to ${sent}`);
  }

  const offPlatform = target?.kind === "zai" || target?.kind === "endpoint";
  const dropCache = target?.stripCacheControl ?? offPlatform;
  if (dropCache) {
    const cleaned = stripCacheControl(next);
    if (cleaned !== next) {
      next = cleaned;
      changes.push("cache_control removed");
    }
  }

  next = offPlatformBody(next, target, offPlatform, changes);
  next = boundThinking(next, target, changes);

  return { body: next, changes };
}

/**
 * Sent with another account's login, signed thinking from the conversation's
 * earlier turns may belong to another organization, which Anthropic can refuse
 * with a 400 ("Invalid signature in thinking block"). Its documented answer is
 * to drop such blocks instead (`block_binding.prefix_mismatch_behavior:
 * "drop_block"`, with the thinking-binding beta, headers.js), which costs only
 * the dropped reasoning and is not billed. Measured 20 Dec 2026 with a
 * subscription login: accepted, and a block replayed into another conversation
 * came back listed as dropped. A session on its own login is left exactly as
 * Claude Code sent it, and a binding the client chose itself is kept.
 */
function boundThinking(body, target, changes) {
  const { thinking } = body;
  const usable = thinking && typeof thinking === "object" && thinking.type !== "disabled" && !thinking.block_binding;
  if (!usable || target?.kind !== "anthropic") return body;
  changes.push("thinking from another account dropped rather than refused");
  return { ...body, thinking: { ...thinking, block_binding: { prefix_mismatch_behavior: "drop_block" } } };
}

/**
 * `metadata.user_id` is an Anthropic-account-scoped identifier, so it goes by
 * default off-platform; an endpoint also gets the plain Messages subset.
 */
function offPlatformBody(body, target, offPlatform, changes) {
  let next = body;
  const dropMetadata = target?.stripMetadata ?? offPlatform;
  if (dropMetadata && Object.hasOwn(next, "metadata")) {
    next = stripMetadata(next);
    changes.push("metadata removed");
  }
  if (offPlatform && Object.hasOwn(next, "safeguards")) {
    // Auto mode's server check runs only at Anthropic. Without the field the
    // reply carries no verdict, so Claude Code sends its own command check,
    // which the router gives to Claude (handler.js, PERMISSION_CHECK).
    next = { ...next };
    delete next.safeguards;
    changes.push("auto mode's server check left for Claude Code's own command check");
  }
  if (target?.kind === "endpoint") {
    next = adaptForEndpoint(next);
    changes.push("reduced to the plain Messages subset");
  }
  return next;
}

/**
 * Serialize, and say how many bytes that is.
 *
 * The length is needed for `content-length`, and computing it from the same
 * string that is sent is the only way the two cannot disagree.
 */
export function serializeBody(body) {
  const text = JSON.stringify(body);
  return { text, bytes: Buffer.byteLength(text, "utf8") };
}
