/* eslint-disable unicorn/prefer-https -- the fake LAN endpoints are plain http, as vLLM is */
// Asking your own model server what it is, before the router offers it work.

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { listEndpointModels, probeEndpoint, probeToolUse } from "../src/router/endpoints.js";
import { fakeUpstream } from "./router-fixtures.js";

const URL_ = "http://ml.test:8000";
const models = (...data) => Response.json({ data });
const toolReply = () =>
  Response.json({ content: [{ type: "tool_use", name: "read_file", input: { path: "/etc/hostname" } }] });

describe("listing an endpoint's models", () => {
  it("reads ids and context lengths from the OpenAI-shaped list", async () => {
    const fetchImpl = fakeUpstream([
      {
        reply: () =>
          models(
            { id: "qwen", max_model_len: 32_768 },
            { id: "other" },
            { notId: 1 },
            { id: "frac", max_model_len: 1.5 },
          ),
      },
    ]);
    const out = await listEndpointModels(URL_, { fetchImpl });
    assert.deepEqual(out, [
      { id: "qwen", contextWindow: 32_768 },
      { id: "other", contextWindow: null },
      { id: "frac", contextWindow: null },
    ]);
    assert.equal(fetchImpl.calls[0].url, `${URL_}/v1/models`);
  });

  it("throws with the status when the server refuses", async () => {
    const fetchImpl = fakeUpstream([{ reply: () => new Response("", { status: 401 }) }]);
    await assert.rejects(listEndpointModels(URL_, { fetchImpl }), /answered 401/u);
  });

  it("treats a body with no data array as no models", async () => {
    const fetchImpl = fakeUpstream([{ reply: () => Response.json({ object: "list" }) }]);
    assert.deepEqual(await listEndpointModels(URL_, { fetchImpl }), []);
  });
});

describe("probing tool use", () => {
  it("says yes when a tool_use block comes back, after sending one tool to /v1/messages", async () => {
    const fetchImpl = fakeUpstream([{ reply: toolReply }]);
    assert.deepEqual(await probeToolUse(URL_, "qwen", { fetchImpl }), { tools: true, detail: null });
    const [call] = fetchImpl.calls;
    assert.equal(call.url, `${URL_}/v1/messages`);
    assert.equal(call.json.model, "qwen");
    assert.equal(call.json.tools.length, 1);
    assert.equal(call.headers.get("anthropic-version"), "2023-06-01");
    assert.equal(call.authorization, null);
  });

  it("says no, with what it said, when vLLM refuses tool choice", async () => {
    const fetchImpl = fakeUpstream([
      { reply: () => new Response('"auto" tool choice requires --enable-auto-tool-choice', { status: 400 }) },
    ]);
    const out = await probeToolUse(URL_, "qwen", { fetchImpl });
    assert.equal(out.tools, false);
    assert.match(out.detail, /^answered 400: "auto" tool choice requires/u);
  });

  it("says no when the model answered in text", async () => {
    const fetchImpl = fakeUpstream([{ reply: () => Response.json({ content: [{ type: "text", text: "sure" }] }) }]);
    assert.deepEqual(await probeToolUse(URL_, "qwen", { fetchImpl }), {
      tools: false,
      detail: "the model answered in text instead",
    });
  });

  it("says no when the reply was not JSON", async () => {
    const fetchImpl = fakeUpstream([{ reply: () => new Response("<html>", { status: 200 }) }]);
    assert.deepEqual(await probeToolUse(URL_, "qwen", { fetchImpl }), {
      tools: false,
      detail: "the reply was not JSON",
    });
  });

  it("propagates a network failure, which is the caller's to report", async () => {
    const fetchImpl = async () => {
      throw new TypeError("fetch failed");
    };
    await assert.rejects(probeToolUse(URL_, "qwen", { fetchImpl }), /fetch failed/u);
  });
});

describe("probing a whole endpoint", () => {
  const upstream = (list) =>
    fakeUpstream([
      { when: "/v1/models", reply: () => models(...list) },
      { when: "/v1/messages", reply: toolReply },
    ]);

  it("takes the one model it serves, with its context and tool support", async () => {
    const out = await probeEndpoint({ url: URL_, fetchImpl: upstream([{ id: "qwen", max_model_len: 8192 }]) });
    assert.deepEqual(out, { model: "qwen", contextWindow: 8192, tools: true, toolsDetail: null });
  });

  it("takes the model it was told to", async () => {
    const fetchImpl = upstream([{ id: "a" }, { id: "b", max_model_len: 100 }]);
    const out = await probeEndpoint({ url: URL_, model: "b", fetchImpl });
    assert.equal(out.model, "b");
    assert.equal(out.contextWindow, 100);
    assert.equal(fetchImpl.calls.at(-1).json.model, "b", "and probes tools on that one");
  });

  it("refuses to choose between several models", async () => {
    await assert.rejects(
      probeEndpoint({ url: URL_, fetchImpl: upstream([{ id: "a" }, { id: "b" }]) }),
      /serves a, b; name one with --model/u,
    );
  });

  it("refuses a model the server does not serve, listing what it does", async () => {
    await assert.rejects(
      probeEndpoint({ url: URL_, model: "nope", fetchImpl: upstream([{ id: "a" }]) }),
      /does not serve "nope"; it serves a/u,
    );
  });

  it("refuses a server that serves nothing, before asking it anything else", async () => {
    const fetchImpl = upstream([]);
    await assert.rejects(probeEndpoint({ url: URL_, fetchImpl }), /serves no model/u);
    assert.equal(fetchImpl.calls.length, 1);
  });

  it("reports tools false with the reason rather than failing", async () => {
    const fetchImpl = fakeUpstream([
      { when: "/v1/models", reply: () => models({ id: "qwen" }) },
      { when: "/v1/messages", reply: () => new Response("no parser", { status: 400 }) },
    ]);
    const out = await probeEndpoint({ url: URL_, fetchImpl });
    assert.equal(out.tools, false);
    assert.match(out.toolsDetail, /400/u);
  });
});
