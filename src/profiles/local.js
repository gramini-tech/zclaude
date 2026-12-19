// Your own model servers as profiles: vLLM on a machine on your LAN or VPN, a
// DGX Spark, anything that answers Anthropic's Messages API.
//
// A local profile is never an account a session runs on: it cannot be
// launched, made the active account, pinned to a folder or chosen by Auto. It
// is one model on one server, and the class of Claude model it stands in for,
// chosen when it is added (haiku, sonnet, opus or fable). It answers requests
// of that class and every class below it, which the router sends it when it is
// on. The default route table sends only sonnet- and haiku-class work (what
// subagents and helpers ask for) to the alternates, and the main agent's opus
// and fable work to Claude alone, so an opus- or fable-equivalent server is
// used only where you route that class to the alternates yourself.
//
// Adding one asks the server what it serves, how long a context each model
// takes and whether tool calls are parsed (a subagent's turns are mostly tool
// calls; vLLM parses them only with --enable-auto-tool-choice and a
// --tool-call-parser), and where it is: on this machine, the LAN or a VPN is
// local, anything else is the internet.

import { lookup } from "node:dns/promises";
import { isIP } from "node:net";

import { usageError } from "../errors.js";

/** The classes a model can stand in for, lowest first. */
export const CLASS_ORDER = Object.freeze(["haiku", "sonnet", "opus", "fable"]);
/** What a server stands in for when nobody chose: the work subagents ask for. */
export const DEFAULT_EQUIVALENT = "sonnet";

/** Whether a server standing in for `equivalent` may answer a request of class `klass`. */
export function answersClass(equivalent, klass) {
  const own = CLASS_ORDER.indexOf(equivalent);
  const asked = CLASS_ORDER.indexOf(klass);
  return own !== -1 && asked !== -1 && asked <= own;
}

/** The class a person typed, or a usage error naming the four. */
export function parseEquivalent(value) {
  if (value === undefined || value === null) return null;
  const key = String(value).trim().toLowerCase();
  if (!CLASS_ORDER.includes(key))
    throw usageError(`"${value}" is not a class.`, `One of: ${CLASS_ORDER.join(", ")} (lowest to highest).`);
  return key;
}

/** Where a server is, by address. */
export const NETWORKS = Object.freeze({
  machine: "this machine",
  lan: "LAN",
  vpn: "VPN",
  internet: "internet",
});

function networkOf4(address) {
  const [a, b] = address.split(".").map(Number);
  if (a === 127) return "machine";
  if (a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) || (a === 169 && b === 254))
    return "lan";
  if (a === 100 && b >= 64 && b <= 127) return "vpn";
  return "internet";
}

/**
 * Where an address is. 100.64.0.0/10 is carrier-grade NAT space, which is
 * what Tailscale, Headscale and most mesh VPNs hand out, so an address there
 * reached from this machine is a VPN peer.
 * @param {string} address
 * @returns {keyof typeof NETWORKS}
 */
export function networkOf(address) {
  const family = isIP(address);
  if (family === 4) return networkOf4(address);
  if (family === 6) {
    const lower = address.toLowerCase();
    // Loopback in any spelling (0:0:0:0:0:0:0:1 too): the URL parser
    // compresses it. Only for this check, since it also rewrites an
    // IPv4-mapped address into hex, which the next rule reads dotted.
    if (new URL(`http://[${address}]/`).hostname === "[::1]") return "machine";
    // An IPv4 address written as IPv6 is classed as the IPv4 address.
    const mapped = lower.startsWith("::ffff:") ? lower.slice(7) : null;
    if (mapped && isIP(mapped) === 4) return networkOf4(mapped);
    // Tailscale's range sits inside the private fc00::/7, so it is checked first.
    if (lower.startsWith("fd7a:115c:a1e0:")) return "vpn";
    if (/^f[cd]/u.test(lower) || /^fe[89ab]/u.test(lower)) return "lan";
    return "internet";
  }
  return "internet";
}

/**
 * Where a server is, from its URL: the host's addresses, the most distant one
 * deciding (a name that resolves to a LAN address and a public one is not
 * kept on the LAN).
 * @param {string} url
 * @param {{lookupImpl?: typeof lookup}} [options]
 */
export async function locateServer(url, { lookupImpl = lookup } = {}) {
  const host = new URL(url).hostname.replaceAll(/^\[|\]$/gu, "");
  const addresses = isIP(host)
    ? [host]
    : (await lookupImpl(host, { all: true }).catch(() => [])).map((entry) => entry.address);
  if (addresses.length === 0) throw usageError(`${host} does not resolve from here. Is the VPN up?`);
  const order = ["machine", "lan", "vpn", "internet"];
  const network = addresses.map(networkOf).toSorted((x, y) => order.indexOf(y) - order.indexOf(x))[0];
  return { network, addresses, local: network !== "internet" };
}

/** How a network reads after the word "local". */
export function describeNetwork(network) {
  return network === "internet" ? "over the internet" : `local (${NETWORKS[network] ?? network})`;
}

/**
 * The model list, from the OpenAI-shaped `/v1/models` every vLLM serves.
 * @returns {Promise<Array<{id: string, contextWindow: number | null}>>}
 */
export async function listServerModels(url, { fetchImpl = fetch, timeoutMs = 10_000 } = {}) {
  const response = await fetchImpl(`${url}/v1/models`, { signal: AbortSignal.timeout(timeoutMs) });
  if (!response.ok) throw new Error(`${url}/v1/models answered ${response.status}`);
  const body = /** @type {any} */ (await response.json());
  const data = Array.isArray(body?.data) ? body.data : [];
  return data
    .filter((one) => typeof one?.id === "string")
    .map((one) => ({
      id: one.id,
      contextWindow: Number.isSafeInteger(one.max_model_len) ? one.max_model_len : null,
    }));
}

/**
 * Whether a tool call comes back as a tool call: one small request with one
 * tool. A `tool_use` block is yes; vLLM's "auto tool choice requires" is no.
 * @returns {Promise<{tools: boolean, detail: string | null}>}
 */
export async function probeToolUse(url, model, { fetchImpl = fetch, timeoutMs = 120_000 } = {}) {
  const response = await fetchImpl(`${url}/v1/messages`, {
    method: "POST",
    headers: { "content-type": "application/json", "anthropic-version": "2023-06-01" },
    body: JSON.stringify({
      model,
      max_tokens: 256,
      tools: [
        {
          name: "read_file",
          description: "Read a file from disk",
          input_schema: { type: "object", properties: { path: { type: "string" } }, required: ["path"] },
        },
      ],
      messages: [{ role: "user", content: "Call read_file on /etc/hostname. Reply only with the tool call." }],
    }),
    signal: AbortSignal.timeout(timeoutMs),
  });
  const text = await response.text();
  if (!response.ok) return { tools: false, detail: `answered ${response.status}: ${text.slice(0, 200)}` };
  let body;
  try {
    body = JSON.parse(text);
  } catch {
    return { tools: false, detail: "the reply was not JSON" };
  }
  const called = Array.isArray(body?.content) && body.content.some((block) => block?.type === "tool_use");
  return called ? { tools: true, detail: null } : { tools: false, detail: "the model answered in text instead" };
}

/**
 * The served model a profile is for: the one named, or the only one served.
 * Null when several are served and none was named, which the caller asks about.
 * @param {Array<{id: string, contextWindow: number | null}>} served
 * @param {string | null} wanted
 */
export function chooseModel(served, wanted) {
  if (wanted) {
    const found = served.find((one) => one.id === wanted);
    if (!found)
      throw usageError(
        `The server does not serve "${wanted}".`,
        `It serves ${served.map((one) => one.id).join(", ")}.`,
      );
    return found;
  }
  return served.length === 1 ? served[0] : null;
}

/**
 * Everything a local profile records about its model, asked of the server now.
 * @param {{url: string, model: {id: string, contextWindow: number | null}, fetchImpl?: typeof fetch}} args
 */
export async function inspectModel({ url, model, fetchImpl = fetch }) {
  const probe = await probeToolUse(url, model.id, { fetchImpl });
  return { id: model.id, contextWindow: model.contextWindow, tools: probe.tools, toolsDetail: probe.detail };
}

/** The URL a server is reached at: http(s), no trailing slashes, no path past the base. */
export function serverUrl(raw) {
  let parsed;
  try {
    parsed = new URL(String(raw ?? ""));
  } catch {
    parsed = null;
  }
  if (!parsed || (parsed.protocol !== "http:" && parsed.protocol !== "https:"))
    throw usageError("A local profile needs --url, such as http://ml.lan:8003.");
  let out = parsed.href;
  while (out.endsWith("/")) out = out.slice(0, -1);
  return out;
}

/** A model as the registry keeps it, or null. */
export function sanitizeModel(model) {
  if (typeof model?.id !== "string" || !model.id.trim()) return null;
  const window = Number(model.contextWindow);
  return {
    id: model.id.trim(),
    contextWindow: Number.isSafeInteger(window) && window > 0 ? window : null,
    tools: model.tools === true,
  };
}

/** "qwen3.6-35b-a3b as sonnet (131072 tokens, tools)", for a listing. */
export function describeModel(model, equivalent) {
  if (!model) return "no model";
  const notes = [model.contextWindow ? `${model.contextWindow} tokens` : null, model.tools ? "tools" : "no tools"]
    .filter(Boolean)
    .join(", ");
  return `${model.id} as ${equivalent} (${notes})`;
}

/** The classes a server of this equivalence answers, as a phrase: "haiku-class", "sonnet- and haiku-class". */
function answeredPhrase(equivalent) {
  const answered = CLASS_ORDER.slice(0, CLASS_ORDER.indexOf(equivalent) + 1).toReversed();
  if (answered.length === 1) return `${answered[0]}-class`;
  return `${answered
    .slice(0, -1)
    .map((one) => `${one}-`)
    .join(", ")} and ${answered.at(-1)}-class`;
}

/**
 * Why a local profile cannot be used the way someone asked, said the same way
 * everywhere, naming the classes this server answers.
 * @param {string} name
 * @param {string} what
 * @param {string} [equivalent] the server's class, DEFAULT_EQUIVALENT when unknown
 */
export function notPrimary(name, what, equivalent = DEFAULT_EQUIVALENT) {
  const klass = CLASS_ORDER.includes(equivalent) ? equivalent : DEFAULT_EQUIVALENT;
  return usageError(
    `"${name}" is a local model server, so it cannot ${what}.`,
    `It answers ${answeredPhrase(klass)} work for your sessions through the router (\`zclaude router on\`); the main agent stays on Claude.`,
  );
}
