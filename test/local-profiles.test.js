// A model server of your own as a profile (provider `vllm`): where it is, what
// it serves, how it is added, listed, shown, checked, renamed and removed.
//
// No name is resolved and no host is reached: the server is a fake vLLM on
// 127.0.0.1, and every lookup goes through an injected lookupImpl.

/* eslint-disable sonarjs/no-hardcoded-ip -- this file classifies addresses; none is ever connected to */
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { mkdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, afterEach, before, describe, it } from "node:test";

import { cmdProfile, forgetAllProfiles } from "../src/profile-commands.js";
import { deleteProfile, createProfile } from "../src/profiles/launch.js";
import {
  answersClass,
  chooseModel,
  CLASS_ORDER,
  DEFAULT_EQUIVALENT,
  describeModel,
  describeNetwork,
  inspectModel,
  listServerModels,
  locateServer,
  networkOf,
  notPrimary,
  parseEquivalent,
  probeToolUse,
  sanitizeModel,
  serverUrl,
} from "../src/profiles/local.js";
import { getRegistered, listRegistered, putRegistered, readRegistry, registryPath } from "../src/profiles/registry.js";
import { allSessions } from "../src/sessions/index.js";
import { readCache, usageKeyOf } from "../src/usage/index.js";
import { captureOutput, isolatedEnv, mockFetch, tempHome } from "./helpers.js";

const usageError = (message) => (error) => {
  assert.equal(error.exitCode, 2, `${message}: exit code 2, got ${error.exitCode} (${error.message})`);
  assert.match(error.message, message);
  return true;
};

/** Every lookup answers from this table; anything else is a failing lookup. */
const lookupOf =
  (table) =>
  async (host, { all }) => {
    const found = table[host];
    if (!found) throw Object.assign(new Error(`getaddrinfo ENOTFOUND ${host}`), { code: "ENOTFOUND" });
    return all ? found.map((address) => ({ address, family: isFamily(address) })) : { address: found[0] };
  };
const isFamily = (address) => (address.includes(":") ? 6 : 4);
/** A lookup that must never be called: the host is a literal address. */
const noLookup = async (host) => {
  throw new Error(`looked up ${host}`);
};

describe("where an address is", () => {
  const cases = [
    // IPv4 loopback, the whole 127/8.
    ["127.0.0.1", "machine"],
    ["127.255.255.254", "machine"],
    // RFC 1918 and link-local, which stay on the LAN.
    ["10.1.2.3", "lan"],
    ["172.16.0.1", "lan"],
    ["172.31.255.255", "lan"],
    ["192.168.1.1", "lan"],
    ["169.254.10.20", "lan"],
    // The edges of those blocks are the internet.
    ["172.15.0.1", "internet"],
    ["172.32.0.1", "internet"],
    ["192.169.1.1", "internet"],
    ["169.253.1.1", "internet"],
    ["11.0.0.1", "internet"],
    // 100.64.0.0/10 is what Tailscale and most mesh VPNs hand out.
    ["100.64.0.1", "vpn"],
    ["100.100.101.102", "vpn"],
    ["100.127.255.254", "vpn"],
    ["100.63.0.1", "internet"],
    ["100.128.0.1", "internet"],
    ["8.8.8.8", "internet"],
    ["0.0.0.0", "internet"],
    // IPv6 loopback and an IPv4 address written as IPv6, classed as the IPv4 address.
    ["::1", "machine"],
    ["::ffff:127.0.0.1", "machine"],
    ["::FFFF:10.0.0.1", "lan"],
    ["::ffff:100.100.1.2", "vpn"],
    ["::ffff:8.8.8.8", "internet"],
    // Tailscale's range sits inside the private fc00::/7 and is checked first.
    ["fd7a:115c:a1e0::1", "vpn"],
    ["FD7A:115C:A1E0:0:0:0:0:1", "vpn"],
    ["fd7a:115c:a1e1::1", "lan"],
    ["fd12:3456:789a::1", "lan"],
    ["fc00::1", "lan"],
    ["fe80::1", "lan"],
    ["febf::1", "lan"],
    ["fec0::1", "internet"],
    ["2001:db8::1", "internet"],
    ["64:ff9b::1", "internet"],
    ["::", "internet"],
    // A name or nothing is classed by its addresses, never by itself.
    ["ml.lan", "internet"],
    ["", "internet"],
  ];
  for (const [address, expected] of cases) {
    it(`${address || "(empty)"} is ${expected}`, () => {
      assert.equal(networkOf(address), expected);
    });
  }
});

describe("where a server is", () => {
  it("is read off the host's addresses, the most distant one deciding", async () => {
    const lan = await locateServer("https://ml.lan:8003", {
      lookupImpl: lookupOf({ "ml.lan": ["192.168.1.20", "192.168.1.21"] }),
    });
    assert.deepEqual(lan, { network: "lan", addresses: ["192.168.1.20", "192.168.1.21"], local: true });
    assert.deepEqual(
      await locateServer("https://box.tailnet:8000", { lookupImpl: lookupOf({ "box.tailnet": ["100.96.1.2"] }) }),
      { network: "vpn", addresses: ["100.96.1.2"], local: true },
    );
    assert.deepEqual(
      await locateServer("https://ml.example.com", { lookupImpl: lookupOf({ "ml.example.com": ["203.0.113.9"] }) }),
      { network: "internet", addresses: ["203.0.113.9"], local: false },
    );
  });

  it("is not kept on the LAN by a name that also resolves to a public address", async () => {
    const found = await locateServer("https://ml.lan:8003", {
      lookupImpl: lookupOf({ "ml.lan": ["192.168.1.20", "203.0.113.9"] }),
    });
    assert.equal(found.network, "internet");
    assert.equal(found.local, false);
  });

  it("orders the networks machine, LAN, VPN, internet", async () => {
    const at = (addresses) =>
      locateServer("http://h", { lookupImpl: lookupOf({ h: addresses }) }).then((found) => found.network);
    assert.equal(await at(["127.0.0.1", "192.168.1.2"]), "lan");
    assert.equal(await at(["127.0.0.1", "100.96.1.2"]), "vpn");
    assert.equal(await at(["192.168.1.2", "100.96.1.2"]), "vpn");
    assert.equal(await at(["100.96.1.2", "203.0.113.9"]), "internet");
    assert.equal(await at(["fe80::1", "fd7a:115c:a1e0::1"]), "vpn");
  });

  it("takes a literal address as it is, with no lookup", async () => {
    assert.deepEqual(await locateServer("http://127.0.0.1:8003", { lookupImpl: noLookup }), {
      network: "machine",
      addresses: ["127.0.0.1"],
      local: true,
    });
    assert.deepEqual(await locateServer("http://[::1]:8003", { lookupImpl: noLookup }), {
      network: "machine",
      addresses: ["::1"],
      local: true,
    });
    assert.equal((await locateServer("http://100.96.1.2:8000", { lookupImpl: noLookup })).network, "vpn");
  });

  it("refuses a name that resolves to nothing, and asks after the VPN", async () => {
    const failing = async () => {
      throw Object.assign(new Error("getaddrinfo ENOTFOUND gone.lan"), { code: "ENOTFOUND" });
    };
    await assert.rejects(
      locateServer("https://gone.lan:8003", { lookupImpl: failing }),
      usageError(/gone\.lan does not resolve from here\. Is the VPN up\?/u),
    );
    await assert.rejects(
      locateServer("https://empty.lan:8003", { lookupImpl: lookupOf({ "empty.lan": [] }) }),
      usageError(/empty\.lan does not resolve/u),
    );
  });

  it("reads the network after the word local, or as the internet", () => {
    assert.equal(describeNetwork("machine"), "local (this machine)");
    assert.equal(describeNetwork("lan"), "local (LAN)");
    assert.equal(describeNetwork("vpn"), "local (VPN)");
    assert.equal(describeNetwork("internet"), "over the internet");
  });
});

describe("the class a model stands in for", () => {
  it("is one of four, lowest first, and sonnet when nobody chose", () => {
    assert.deepEqual([...CLASS_ORDER], ["haiku", "sonnet", "opus", "fable"]);
    assert.equal(DEFAULT_EQUIVALENT, "sonnet");
  });

  it("answers its own class and every class below it, and nothing above", () => {
    const answers = {
      haiku: ["haiku"],
      sonnet: ["haiku", "sonnet"],
      opus: ["haiku", "sonnet", "opus"],
      fable: ["haiku", "sonnet", "opus", "fable"],
    };
    for (const [equivalent, yes] of Object.entries(answers))
      for (const klass of CLASS_ORDER)
        assert.equal(answersClass(equivalent, klass), yes.includes(klass), `${equivalent} / ${klass}`);
    assert.equal(answersClass("gpt", "haiku"), false, "a class that does not exist answers nothing");
    assert.equal(answersClass("opus", "gpt"), false);
    assert.equal(answersClass(undefined, "haiku"), false);
  });

  it("is read from what was typed, or refused naming the four", () => {
    assert.equal(parseEquivalent("opus"), "opus");
    assert.equal(parseEquivalent("  Fable "), "fable");
    assert.equal(parseEquivalent(undefined), null);
    assert.equal(parseEquivalent(null), null);
    assert.throws(() => parseEquivalent("gpt"), usageError(/"gpt" is not a class\./u));
    assert.throws(
      () => parseEquivalent("gpt"),
      (error) => error.hint === "One of: haiku, sonnet, opus, fable (lowest to highest).",
    );
  });
});

describe("choosing the model", () => {
  const served = [
    { id: "qwen3.6-35b", contextWindow: 131_072 },
    { id: "glm-5.3", contextWindow: null },
  ];

  it("takes the one named", () => {
    assert.equal(chooseModel(served, "glm-5.3"), served[1]);
    assert.equal(chooseModel(served, "qwen3.6-35b"), served[0]);
  });

  it("refuses a name the server does not serve, listing what it does", () => {
    assert.throws(() => chooseModel(served, "llama"), usageError(/The server does not serve "llama"\./u));
    assert.throws(
      () => chooseModel(served, "llama"),
      (error) => error.hint === "It serves qwen3.6-35b, glm-5.3.",
    );
  });

  it("takes the only model served, and asks when several are and none was named", () => {
    assert.equal(chooseModel([served[0]], null), served[0]);
    assert.equal(chooseModel(served, null), null);
    assert.equal(chooseModel([], null), null);
  });
});

describe("asking the server", () => {
  const url = "http://127.0.0.1:8003";
  const toolCall = {
    id: "chatcmpl-1",
    type: "message",
    content: [{ type: "tool_use", id: "call-1", name: "read_file", input: { path: "/etc/hostname" } }],
    stop_reason: "tool_use",
  };
  const refuse = () =>
    Response.json(
      {
        object: "error",
        message: "auto tool choice requires --enable-auto-tool-choice and --tool-call-parser to be set",
        type: "BadRequestError",
        code: 400,
      },
      { status: 400 },
    );

  it("reads the model list from /v1/models, keeping what is a model and its context", async () => {
    const fetchImpl = mockFetch(() =>
      Response.json({
        object: "list",
        data: [
          { id: "qwen3.6-35b", object: "model", max_model_len: 131_072 },
          { id: "glm-5.3", object: "model" },
          { id: "short", max_model_len: "4096" },
          { object: "model", max_model_len: 9 },
          "not a model",
        ],
      }),
    );
    assert.deepEqual(await listServerModels(url, { fetchImpl }), [
      { id: "qwen3.6-35b", contextWindow: 131_072 },
      { id: "glm-5.3", contextWindow: null },
      { id: "short", contextWindow: null },
    ]);
    assert.equal(fetchImpl.calls[0].url, `${url}/v1/models`);
    assert.equal(fetchImpl.calls[0].method, "GET");
    assert.deepEqual(await listServerModels(url, { fetchImpl: mockFetch(() => Response.json({ data: "none" })) }), []);
    await assert.rejects(
      listServerModels(url, { fetchImpl: mockFetch(() => new Response("down", { status: 503 })) }),
      /\/v1\/models answered 503$/u,
    );
  });

  it("says tools work when a tool call comes back as a tool call", async () => {
    const seen = [];
    const fetchImpl = async (target, init) => {
      seen.push({ target: String(target), init });
      return Response.json(toolCall);
    };
    assert.deepEqual(await probeToolUse(url, "qwen3.6-35b", { fetchImpl }), { tools: true, detail: null });
    const [call] = seen;
    assert.equal(call.target, `${url}/v1/messages`);
    assert.equal(call.init.method, "POST");
    assert.equal(call.init.headers["anthropic-version"], "2023-06-01");
    assert.equal(call.init.headers["content-type"], "application/json");
    assert.ok(call.init.signal instanceof AbortSignal, "the request can time out");
    const body = JSON.parse(call.init.body);
    assert.equal(body.model, "qwen3.6-35b");
    assert.deepEqual(
      body.tools.map((tool) => tool.name),
      ["read_file"],
    );
    assert.equal(body.messages.length, 1);
  });

  it("says tools do not work on vLLM's auto-tool-choice refusal, a text answer or a reply that is not JSON", async () => {
    const refused = await probeToolUse(url, "qwen3.6-35b", { fetchImpl: mockFetch(refuse) });
    assert.equal(refused.tools, false);
    assert.match(refused.detail, /^answered 400: .*auto tool choice requires/u);
    assert.deepEqual(
      await probeToolUse(url, "m", {
        fetchImpl: mockFetch(() => Response.json({ content: [{ type: "text", text: "ok" }] })),
      }),
      { tools: false, detail: "the model answered in text instead" },
    );
    assert.deepEqual(
      await probeToolUse(url, "m", { fetchImpl: mockFetch(() => new Response("<html>", { status: 200 })) }),
      { tools: false, detail: "the reply was not JSON" },
    );
    assert.deepEqual(
      await probeToolUse(url, "m", { fetchImpl: mockFetch(() => Response.json({ content: "nothing" })) }),
      { tools: false, detail: "the model answered in text instead" },
    );
  });

  it("puts the model and the tool answer together", async () => {
    const model = { id: "qwen3.6-35b", contextWindow: 131_072 };
    assert.deepEqual(await inspectModel({ url, model, fetchImpl: mockFetch(() => Response.json(toolCall)) }), {
      id: "qwen3.6-35b",
      contextWindow: 131_072,
      tools: true,
      toolsDetail: null,
    });
    const no = await inspectModel({ url, model, fetchImpl: mockFetch(refuse) });
    assert.equal(no.tools, false);
    assert.match(no.toolsDetail, /auto tool choice requires/u);
  });
});

describe("the server's URL", () => {
  it("is http or https, with no trailing slash and whatever path it was given", () => {
    assert.equal(serverUrl("https://ml.lan:8003"), "https://ml.lan:8003");
    assert.equal(serverUrl("https://ml.lan:8003/"), "https://ml.lan:8003");
    assert.equal(serverUrl("https://ml.lan:8443////"), "https://ml.lan:8443");
    assert.equal(serverUrl("https://gateway.example.com/vllm/"), "https://gateway.example.com/vllm");
    assert.equal(serverUrl("http://[fd7a:115c:a1e0::1]:8000"), "http://[fd7a:115c:a1e0::1]:8000");
  });

  it("is refused without a scheme, with another scheme, or with nothing", () => {
    for (const raw of ["ml.lan:8003", "ftp://ml.lan", "localhost", "", undefined, null, "http://"]) {
      assert.throws(
        () => serverUrl(raw),
        usageError(/A local profile needs --url, such as http:\/\/ml\.lan:8003\./u),
        String(raw),
      );
    }
  });
});

describe("what is kept about a model", () => {
  it("is its id trimmed, a positive whole context window or none, and tools only when true", () => {
    assert.deepEqual(sanitizeModel({ id: " qwen ", contextWindow: 131_072, tools: true }), {
      id: "qwen",
      contextWindow: 131_072,
      tools: true,
    });
    assert.deepEqual(sanitizeModel({ id: "qwen", contextWindow: "4096", tools: "yes" }), {
      id: "qwen",
      contextWindow: 4096,
      tools: false,
    });
    for (const window of [0, -5, 1.5, NaN, Infinity, null, "big"])
      assert.equal(sanitizeModel({ id: "qwen", contextWindow: window }).contextWindow, null, String(window));
    for (const model of [null, undefined, {}, { id: "" }, { id: " ".repeat(3) }, { id: 7 }])
      assert.equal(sanitizeModel(model), null);
  });

  it("reads in a listing as the model, the class and what it has", () => {
    assert.equal(
      describeModel({ id: "qwen3.6-35b-a3b", contextWindow: 131_072, tools: true }, "sonnet"),
      "qwen3.6-35b-a3b as sonnet (131072 tokens, tools)",
    );
    assert.equal(describeModel({ id: "m", contextWindow: null, tools: false }, "opus"), "m as opus (no tools)");
    assert.equal(
      describeModel({ id: "m", contextWindow: 8192, tools: false }, "haiku"),
      "m as haiku (8192 tokens, no tools)",
    );
    assert.equal(describeModel(null, "sonnet"), "no model");
  });

  it("is refused as an account the same way everywhere", () => {
    const error = notPrimary("ml", "run a session");
    assert.equal(error.exitCode, 2);
    assert.equal(error.message, `"ml" is a local model server, so it cannot run a session.`);
    assert.match(
      error.hint,
      /It answers sonnet- and haiku-class work for your sessions through the router \(`zclaude router on`\); the main agent stays on Claude\./u,
    );
  });
});

// ------------------------------------------------------------ end to end

/** A fake vLLM: `/v1/models` from `models`, `/v1/messages` from `reply`, every hit recorded. */
async function fakeVllm({ models = [{ id: "qwen3.6-35b-a3b", max_model_len: 131_072 }], reply = "tool" } = {}) {
  const hits = [];
  const toolCall = {
    id: "chatcmpl-1",
    type: "message",
    role: "assistant",
    content: [{ type: "tool_use", id: "call-1", name: "read_file", input: { path: "/etc/hostname" } }],
    stop_reason: "tool_use",
  };
  const server = createServer((request, response) => {
    let body = "";
    request.on("data", (chunk) => {
      body += chunk;
    });
    request.on("end", () => {
      hits.push({ url: request.url, body: body ? JSON.parse(body) : null });
      if (request.url === "/v1/models") {
        response.writeHead(200, { "Content-Type": "application/json" });
        response.end(JSON.stringify({ object: "list", data: models }));
        return;
      }
      response.writeHead(reply === "refuse" ? 400 : 200, { "Content-Type": "application/json" });
      if (reply === "refuse") {
        response.end(
          JSON.stringify({
            object: "error",
            message: "auto tool choice requires --enable-auto-tool-choice and --tool-call-parser to be set",
            type: "BadRequestError",
            code: 400,
          }),
        );
        return;
      }
      response.end(JSON.stringify(reply === "tool" ? toolCall : { content: [{ type: "text", text: "done" }] }));
    });
  });
  await new Promise((resolve) => {
    server.listen(0, "127.0.0.1", resolve);
  });
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    hits,
    close: () =>
      new Promise((resolve) => {
        server.close(resolve);
      }),
  };
}

const capture = captureOutput;

describe("adding a model server, end to end", () => {
  let home;
  let env;
  let server;
  /** @param {string[]} args @param {object} [options] */
  const account = (args, options = {}) =>
    capture(() =>
      cmdProfile(
        { options: { args, ...options }, env, cwd: home.dir },
        { zaiLogin: async () => 0, interactive: false },
      ),
    );
  /** Fails unless the command refuses; returns the error. */
  const refused = async (args, options) => {
    try {
      await account(args, options);
    } catch (error) {
      return error;
    }
    throw new Error(`expected \`account ${args.join(" ")}\` to be refused`);
  };
  const add = (name, options) => account(["add", name], { provider: "vllm", ...options });

  before(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir, { NO_COLOR: "1" });
    server = await fakeVllm();
  });
  after(async () => {
    await server.close();
    await home.cleanup();
  });
  afterEach(async () => {
    await rm(env.ZCLAUDE_HOME, { recursive: true, force: true });
  });

  it("asks the server, probes tools, and records one model and its class, with no directory", async () => {
    const before = server.hits.length;
    const added = await add("ml", { url: server.url });
    assert.match(added.err, /Asking http:\/\/127\.0\.0\.1:\d+ what it serves…/u);
    assert.match(added.err, /Checking whether qwen3\.6-35b-a3b answers tool calls…/u);
    assert.match(added.err, /Added "ml": a local \(this machine\) model server\./u);
    assert.match(
      added.err,
      /qwen3\.6-35b-a3b as sonnet \(131072 tokens, tools\)/u,
      "sonnet is the class when none was given",
    );
    assert.doesNotMatch(
      added.err,
      /main agent's .*-class work stays on Claude/u,
      "that note is for opus and fable only",
    );
    assert.match(added.err, /It takes work when the router is on \(`zclaude router on`\)\./u);
    assert.doesNotMatch(added.err, /only requests without tools/u);
    assert.equal(server.hits.length - before, 2, "the model list, then one tool probe");

    const record = await getRegistered("ml", env);
    assert.equal(record.provider, "vllm");
    assert.equal(record.dir, null);
    assert.deepEqual(record.share, { config: false, history: false });
    assert.equal(record.account, null);
    assert.equal(record.url, server.url);
    assert.equal(record.network, "machine");
    assert.equal(record.equivalent, "sonnet");
    assert.deepEqual(record.model, { id: "qwen3.6-35b-a3b", contextWindow: 131_072, tools: true });
    assert.ok(record.createdAt);
    await assert.rejects(stat(join(env.ZCLAUDE_HOME, "profiles", "ml")), "no config directory is made for a server");
    await assert.rejects(stat(join(env.ZCLAUDE_HOME, "profiles", "ml", "home")));
  });

  it("takes the model and the class named, and says when the main agent's class stays on Claude", async () => {
    const opus = await add("ml-opus", { url: server.url, model: "qwen3.6-35b-a3b", class: "opus" });
    assert.match(opus.err, /Added "ml-opus"/u);
    assert.match(opus.err, /qwen3\.6-35b-a3b as opus \(/u);
    assert.match(
      opus.err,
      /The main agent's opus-class work stays on Claude: it reaches this server only where you route that class to the alternates\./u,
    );
    assert.equal((await getRegistered("ml-opus", env)).equivalent, "opus");

    const fable = await add("ml-fable", { url: server.url, class: "fable" });
    assert.match(fable.err, /The main agent's fable-class work stays on Claude/u);
    const haiku = await add("ml-haiku", { url: server.url, class: "haiku" });
    assert.doesNotMatch(haiku.err, /stays on Claude/u);
    assert.equal((await getRegistered("ml-haiku", env)).equivalent, "haiku");
    const sonnet = await add("ml-sonnet", { url: server.url, class: "sonnet" });
    assert.doesNotMatch(sonnet.err, /stays on Claude/u, "that note is for opus and fable only");
    assert.deepEqual(
      (await listRegistered(env)).map((record) => [record.name, record.equivalent]),
      [
        ["ml-fable", "fable"],
        ["ml-haiku", "haiku"],
        ["ml-opus", "opus"],
        ["ml-sonnet", "sonnet"],
      ],
    );
  });

  it("never replaces a profile that already has the name", async () => {
    await add("ml", { url: server.url });
    const error = await refused(["add", "ml"], { provider: "vllm", url: server.url, class: "opus" });
    assert.match(error.message, /A profile named "ml" already exists\./u);
    assert.equal((await getRegistered("ml", env)).equivalent, "sonnet", "the first one stands");
  });

  it("warns when tool calls do not come back as tool calls", async () => {
    const noTools = await fakeVllm({ reply: "refuse" });
    try {
      const added = await add("ml-refuse", { url: noTools.url });
      assert.match(added.err, /qwen3\.6-35b-a3b as sonnet \(131072 tokens, no tools\)/u);
      assert.match(
        added.err,
        /It gets only requests without tools, which leaves out most subagent work: answered 400: .*auto tool choice requires/u,
      );
      assert.deepEqual((await getRegistered("ml-refuse", env)).model, {
        id: "qwen3.6-35b-a3b",
        contextWindow: 131_072,
        tools: false,
      });
    } finally {
      await noTools.close();
    }
    const text = await fakeVllm({ reply: "text" });
    try {
      const added = await add("ml-text", { url: text.url });
      assert.match(added.err, /the model answered in text instead/u);
    } finally {
      await text.close();
    }
  });

  it("is told the model when the server hosts several, and nothing is registered otherwise", async () => {
    const several = await fakeVllm({
      models: [
        { id: "qwen3.6-35b-a3b", max_model_len: 131_072 },
        { id: "glm-5.3", max_model_len: 202_752 },
      ],
    });
    try {
      const error = await refused(["add", "ml"], { provider: "vllm", url: several.url });
      assert.equal(error.exitCode, 2);
      assert.match(error.message, new RegExp(`^${several.url} serves qwen3\\.6-35b-a3b, glm-5\\.3\\.$`, "u"));
      assert.equal(error.hint, "Name the one this profile is for with --model <id>.");
      assert.deepEqual(await listRegistered(env), []);

      const picked = await add("ml", { url: several.url, model: "glm-5.3" });
      assert.match(picked.err, /glm-5\.3 as sonnet \(202752 tokens, tools\)/u);
      assert.equal((await getRegistered("ml", env)).model.id, "glm-5.3");

      const missing = await refused(["add", "ml2"], { provider: "vllm", url: several.url, model: "llama" });
      assert.match(missing.message, /The server does not serve "llama"\./u);
      assert.equal(missing.hint, "It serves qwen3.6-35b-a3b, glm-5.3.");
      assert.equal(await getRegistered("ml2", env), null, "a refused add registers nothing");
      assert.equal((await getRegistered("ml", env)).model.id, "glm-5.3", "and changes nothing else");
    } finally {
      await several.close();
    }
  });

  it("refuses what it cannot use, naming why, and registers nothing", async () => {
    const needsUrl = await refused(["add", "ml"], { provider: "vllm" });
    assert.match(needsUrl.message, /A local profile needs --url/u);
    assert.match(
      (await refused(["add", "ml"], { provider: "vllm", url: "ml.lan:8003" })).message,
      /A local profile needs --url/u,
    );
    assert.match(
      (await refused(["add", "ml"], { provider: "vllm", url: "ml.lan:8003", model: "x" })).message,
      /needs --url/u,
    );

    const dead = await refused(["add", "ml"], { provider: "vllm", url: "http://127.0.0.1:9/x" });
    assert.equal(dead.exitCode, 2);
    assert.match(dead.message, /^Could not use http:\/\/127\.0\.0\.1:9\/x: /u);

    const badClass = await refused(["add", "ml"], { provider: "vllm", url: server.url, class: "gpt" });
    assert.match(badClass.message, /"gpt" is not a class\./u);

    const none = await fakeVllm({ models: [] });
    try {
      assert.match((await refused(["add", "ml"], { provider: "vllm", url: none.url })).message, /serves no model\./u);
    } finally {
      await none.close();
    }
    assert.deepEqual(await listRegistered(env), []);
  });
});

describe("a model server in the listings", () => {
  let home;
  let env;
  let server;
  let account;
  before(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir, { NO_COLOR: "1" });
    server = await fakeVllm();
    account = (args, options = {}) =>
      capture(() =>
        cmdProfile(
          { options: { args, ...options }, env, cwd: home.dir },
          { zaiLogin: async () => 0, interactive: false },
        ),
      );
    await capture(() =>
      cmdProfile(
        { options: { args: ["add", "ml"], provider: "vllm", url: server.url, class: "sonnet" }, env, cwd: home.dir },
        { zaiLogin: async () => 0, interactive: false },
      ),
    );
    await putRegistered(
      {
        name: "far",
        provider: "vllm",
        url: "https://ml.example.com:8443",
        network: "internet",
        model: { id: "glm-5.3", contextWindow: null, tools: false },
        equivalent: "haiku",
      },
      env,
    );
    await putRegistered({ name: "work", provider: "anthropic" }, env);
  });
  after(async () => {
    await server.close();
    await home.cleanup();
  });

  it("is a row that says what it is, and never a login", async () => {
    const text = await account(["list"]);
    const row = text.out.split("\n").find((line) => /^ml\s/u.test(line));
    assert.match(
      row,
      /^ml\s+vllm\s+local \(this machine\) model server\s+load balancing only · qwen3\.6-35b-a3b as sonnet \(131072 tokens, tools\)$/u,
    );
    assert.match(
      text.out.split("\n").find((line) => /^far\s/u.test(line)),
      /^far\s+vllm\s+over the internet model server\s+load balancing only · glm-5\.3 as haiku \(no tools\)$/u,
    );
    assert.match(
      text.out.split("\n").find((line) => /^work\s/u.test(line)),
      /^work\s+anthropic\s+signed out\s+shares config \+ history$/u,
    );
    assert.doesNotMatch(text.out, /same account as/u, "a server shares an account with nobody");
  });

  it("is the same in JSON, marked as no session's account", async () => {
    const rows = JSON.parse((await account(["list"], { json: true })).out);
    assert.deepEqual(
      rows.find((row) => row.name === "ml"),
      {
        name: "ml",
        provider: "vllm",
        dir: null,
        share: { config: false, history: false },
        signedIn: null,
        identity: null,
        accountKey: "local:ml",
        credential: "none",
        account: "local (this machine) model server",
        sameAccountAs: [],
        binding: { state: "unbound", boundTo: null, signedInAs: null },
        primary: false,
        url: server.url,
        network: "machine",
        local: true,
        model: { id: "qwen3.6-35b-a3b", contextWindow: 131_072, tools: true },
        equivalent: "sonnet",
      },
    );
    const far = rows.find((row) => row.name === "far");
    assert.equal(far.local, false);
    assert.equal(far.network, "internet");
    assert.equal(far.accountKey, "local:far");
    const servers = rows.filter((one) => one.name === "ml" || one.name === "far");
    const accounts = rows.filter((one) => one.name !== "ml" && one.name !== "far");
    for (const row of servers) assert.equal(row.primary, false);
    for (const row of accounts)
      assert.equal(Object.hasOwn(row, "primary"), false, `${row.name} is an account and carries no primary flag`);
    assert.equal(server.hits.length, 2, "listing reads the registry, never the server");
  });

  it("shows where it is, what it serves and what it answers", async () => {
    const shown = await account(["show", "ml"]);
    assert.equal(
      shown.out,
      [
        "profile         ml",
        "provider        local model server (load balancing only: never a session's account)",
        `url             ${server.url}`,
        "network         local (this machine)",
        "model           qwen3.6-35b-a3b as sonnet (131072 tokens, tools)",
        "answers         sonnet-class requests and every class below, where the route table sends them",
        "",
      ].join("\n"),
    );
    assert.equal((await account(["show", "far"])).out.split("\n", 4)[3], "network         over the internet");
    assert.deepEqual(JSON.parse((await account(["show", "ml"], { json: true })).out), {
      name: "ml",
      provider: "vllm",
      primary: false,
      url: server.url,
      network: "machine",
      local: true,
      model: { id: "qwen3.6-35b-a3b", contextWindow: 131_072, tools: true },
      equivalent: "sonnet",
      createdAt: (await getRegistered("ml", env)).createdAt,
    });
    assert.equal(server.hits.length, 2, "show reads the registry too");
  });

  it("is looked up by no usage fetch, and its row says there are no limits", async () => {
    const fetched = [];
    const realFetch = fetch;
    // Standing in for the network, to prove nothing is asked.
    // eslint-disable-next-line unicorn/no-global-object-property-assignment
    globalThis.fetch = async (resource) => {
      fetched.push(String(resource));
      return new Response("nope", { status: 503 });
    };
    const before = server.hits.length;
    try {
      const text = await account(["list", "--usage"], { usage: true });
      assert.equal(server.hits.length, before, "the server is not asked anything for a usage listing");
      assert.ok(
        fetched.every((url) => !url.includes(server.url)),
        `no fetch reaches the server: ${fetched.join(", ")}`,
      );
      const lines = text.out.split("\n");
      const at = lines.findIndex((line) => /^ml\s/u.test(line));
      assert.equal(lines[at + 1].trim(), "no limits: your own machine");
      const far = lines.findIndex((line) => /^far\s/u.test(line));
      assert.equal(lines[far + 1].trim(), "no limits: your own machine");
      assert.match(
        lines[lines.findIndex((line) => /^work\s/u.test(line)) + 1],
        /sign in to see usage|login expired|not signed in/u,
      );
      assert.match(
        (await account(["list"], { usage: true })).out,
        /no limits: your own machine/u,
        "`zclaude usage` is the same listing",
      );
      // Nothing was looked up, so the JSON carries no reading for it and the
      // usage cache never heard of it: no entry, no lookup claimed.
      const rows = JSON.parse((await account(["list", "--usage"], { usage: true, json: true })).out);
      assert.equal(rows.find((row) => row.name === "ml").usage, null);
      assert.equal(rows.find((row) => row.name === "far").usage, null);
      assert.ok(rows.find((row) => row.name === "work").usage, "the account beside it was looked up as usual");
      assert.doesNotMatch(JSON.stringify(await readCache(env)), /local:/u);
    } finally {
      // eslint-disable-next-line unicorn/no-global-object-property-assignment
      globalThis.fetch = realFetch;
    }
    assert.equal(server.hits.length, before);
  });

  it("has its name as its usage key, whatever directory it would have had", async () => {
    assert.equal(await usageKeyOf({ name: "ml", provider: "vllm", dir: null }), "local:ml");
  });
});

describe("checking, renaming and removing a model server", () => {
  let home;
  let env;
  let server;
  let account;
  let add;
  before(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir, { NO_COLOR: "1" });
    server = await fakeVllm();
    account = (args, options = {}) =>
      capture(() =>
        cmdProfile(
          { options: { args, ...options }, env, cwd: home.dir },
          { zaiLogin: async () => 0, interactive: false },
        ),
      );
    add = (name, options) => account(["add", name], { provider: "vllm", ...options });
  });
  afterEach(async () => {
    await rm(env.ZCLAUDE_HOME, { recursive: true, force: true });
  });
  after(async () => {
    await server.close();
    await home.cleanup();
  });

  it("is quiet while the server answers and still serves the model", async () => {
    await add("ml", { url: server.url });
    const before = server.hits.length;
    const check = await account(["doctor"]);
    assert.equal(server.hits.length - before, 1, "the model list is asked once");
    assert.match(check.err, /Checked 1 profile\. Nothing looks wrong\./u);
    assert.equal(check.out, "");
  });

  it("reports a server that stopped answering or dropped the model, without touching anything else", async () => {
    await putRegistered(
      { name: "vpn", provider: "vllm", url: "http://127.0.0.1:9/x", network: "vpn", model: { id: "m" } },
      env,
    );
    await add("ml", { url: server.url });
    const check = await account(["doctor"]);
    assert.match(check.err, /vpn: http:\/\/127\.0\.0\.1:9\/x is not answering \(/u);
    assert.match(check.err, /Is the VPN up\?/u);
    assert.doesNotMatch(check.err, /ml:/u);
    assert.doesNotMatch(check.err, /Is the server running\?/u);

    server.hits.length = 0;
    const gone = await fakeVllm({ models: [{ id: "other", max_model_len: 8 }] });
    await putRegistered({ name: "ml", provider: "vllm", url: gone.url, network: "machine", model: { id: "m" } }, env);
    try {
      const dropped = await account(["doctor"]);
      assert.match(dropped.err, /ml: .* no longer serves m/u);
      assert.match(dropped.err, /`zclaude account remove ml` and add it again for the model it serves now\./u);
    } finally {
      await gone.close();
    }
  });

  it("renames without speaking of a login or a directory", async () => {
    await add("ml", { url: server.url });
    const renamed = await account(["rename", "ml", "box"]);
    assert.match(renamed.err, /"ml" is now "box"\./u);
    assert.doesNotMatch(renamed.err, /login and directory are unchanged/u);
    assert.equal((await getRegistered("box", env)).url, server.url);
    assert.equal(await getRegistered("ml", env), null);
  });

  it("is removed by its registry entry alone; no directory is read or touched", async () => {
    await add("ml", { url: server.url });
    // Something that happens to sit where a profile's directory would be.
    const decoy = join(env.ZCLAUDE_HOME, "profiles", "ml", "home");
    await mkdir(decoy, { recursive: true });
    await writeFile(join(decoy, "keep.txt"), "keep\n");
    const before = server.hits.length;

    const needsYes = await account(["remove", "ml"]).catch((error) => error);
    assert.equal(needsYes.exitCode, 2);
    assert.match(needsYes.message, /Removing a profile without a terminal needs --yes\./u);
    assert.equal(needsYes.hint, "Example: zclaude account remove ml --yes");
    assert.ok(await getRegistered("ml", env));

    const removed = await account(["remove", "ml"], { yes: true });
    assert.match(removed.err, /^✓ Removed "ml"\.$/mu);
    assert.doesNotMatch(removed.err, / and \//u, "nothing was deleted from disk, so no path is named");
    assert.doesNotMatch(removed.err, /Removed the Claude Code login/u);
    assert.equal(await getRegistered("ml", env), null);
    assert.equal(await readFile(join(decoy, "keep.txt"), "utf8"), "keep\n");
    assert.equal(server.hits.length, before, "removal never asks the server");
  });

  it("leaves the name free for an account afterwards", async () => {
    await add("ml", { url: server.url });
    await deleteProfile(await getRegistered("ml", env), env);
    const { record } = await createProfile({ name: "ml", provider: "anthropic", env });
    assert.equal(record.dir, join(env.ZCLAUDE_HOME, "profiles", "ml", "home"));
    assert.equal((await stat(record.dir)).isDirectory(), true);
  });

  it("is skipped when every profile's credentials are forgotten", async () => {
    await add("ml", { url: server.url });
    const all = await forgetAllProfiles(env);
    assert.deepEqual(all, { profiles: ["ml"], forgotten: [] });
    assert.ok(await getRegistered("ml", env), "forgetting credentials unregisters nothing");
  });
});

describe("a model server and the file system", () => {
  let home;
  let env;
  before(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir);
  });
  after(() => home.cleanup());

  it("has no session: a process whose directory cannot be read is nobody's, not the server's", async () => {
    const work = await putRegistered({ name: "work", provider: "anthropic" }, env);
    await putRegistered(
      { name: "ml", provider: "vllm", url: "http://127.0.0.1:8003", network: "machine", model: { id: "m" } },
      env,
    );
    const psImpl = async () => "102 claude\n";
    const unreadable = await allSessions({ env, reap: false, psImpl, dirOf: async () => null });
    assert.deepEqual(
      unreadable.map((session) => session.profile),
      [null],
    );
    const plain = await allSessions({ env, reap: false, psImpl, dirOf: async () => "" });
    assert.deepEqual(
      plain.map((session) => session.profile),
      ["claude"],
    );
    const inWork = await allSessions({ env, reap: false, psImpl, dirOf: async () => work.dir });
    assert.deepEqual(
      inWork.map((session) => session.profile),
      ["work"],
    );
  });

  it("is registered whole, or dropped: a record with no URL or no model is not one", async () => {
    const good = await putRegistered(
      {
        name: "ml",
        provider: "vllm",
        url: "http://127.0.0.1:8003",
        network: "lan",
        model: { id: "m", contextWindow: 8 },
        equivalent: "opus",
      },
      env,
    );
    assert.equal(good.dir, null);
    assert.deepEqual(good.share, { config: false, history: false });
    assert.equal(good.account, null);
    assert.deepEqual(
      Object.keys((await readRegistry(env)).profiles).toSorted((a, b) => a.localeCompare(b)),
      ["ml", "work"],
      "the server is stored beside the account, as a record of its own kind",
    );

    await assert.rejects(
      putRegistered({ name: "nounl", provider: "vllm", model: { id: "m" } }, env),
      /"nounl" needs a server URL and a model\./u,
    );
    await assert.rejects(
      putRegistered({ name: "nomodel", provider: "vllm", url: "http://127.0.0.1:8003" }, env),
      /"nomodel" needs a server URL and a model\./u,
    );
    await assert.rejects(
      putRegistered({ name: "badid", provider: "vllm", url: "http://127.0.0.1:8003", model: { id: "  " } }, env),
      /needs a server URL and a model\./u,
    );
    // A scheme and nothing else passes a glance at the string and is still no address.
    await assert.rejects(
      putRegistered({ name: "bare", provider: "vllm", url: "http://", model: { id: "m" } }, env),
      /"bare" needs a server URL and a model\./u,
    );

    const stored = JSON.parse(await readFile(registryPath(env), "utf8"));
    for (const name of ["nounl", "nomodel", "badid", "noscheme"]) {
      stored.profiles[name] = { provider: "vllm", url: "http://127.0.0.1:8003", model: { id: "m" } };
    }
    delete stored.profiles.nounl.url;
    delete stored.profiles.nomodel.model;
    stored.profiles.badid.model.id = "";
    stored.profiles.noscheme.url = "127.0.0.1:8003";
    stored.profiles.bare = { provider: "vllm", url: "http://", model: { id: "m" } };
    await writeFile(registryPath(env), JSON.stringify(stored));
    assert.deepEqual(
      (await listRegistered(env)).map((record) => record.name).toSorted((a, b) => a.localeCompare(b)),
      ["ml", "work"],
      "the damaged ones are dropped on read",
    );
  });

  it("falls back to the internet and to sonnet for what it was not told", async () => {
    const record = await putRegistered(
      {
        name: "odd",
        provider: "vllm",
        url: "http://127.0.0.1:8003",
        model: { id: "m" },
        network: "mars",
        equivalent: "gpt",
      },
      env,
    );
    assert.equal(record.network, "internet");
    assert.equal(record.equivalent, "sonnet");
    const kept = await putRegistered(
      { name: "odd", provider: "vllm", url: "http://127.0.0.1:8003", model: { id: "m" }, label: "ML box" },
      env,
    );
    assert.equal(kept.label, "ML box");
    const slashed = await putRegistered(
      { name: "slashed", provider: "vllm", url: "http://127.0.0.1:8003/", model: { id: "m" } },
      env,
    );
    assert.equal(slashed.url, "http://127.0.0.1:8003", "one spelling of the base URL, whoever wrote the record");
    assert.equal(kept.createdAt, record.createdAt, "registering again keeps when it was first registered");
    await assert.rejects(stat(join(env.ZCLAUDE_HOME, "profiles")), "no directory was ever made for a server");
  });
});
