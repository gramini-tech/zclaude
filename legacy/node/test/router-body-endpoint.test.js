import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { adaptForEndpoint, rewriteBody } from "../src/router/body.js";

// The shape Claude Code 2.1.353 sends for a haiku-class subagent turn, captured
// through a logging proxy (roles and block types only), which vLLM 0.19 refused
// with "messages.1.role: Input should be 'user' or 'assistant'".
const captured = () => ({
  model: "claude-haiku-5-5",
  max_tokens: 32_000,
  stream: true,
  system: [{ type: "text", text: "You are a subagent." }],
  thinking: { type: "enabled", budget_tokens: 4000 },
  context_management: { edits: [] },
  output_config: { effort: "low" },
  metadata: { user_id: "u" },
  tools: [
    { name: "Read", description: "read", input_schema: { type: "object" } },
    { type: "web_search_20250305", name: "web_search" },
  ],
  messages: [
    { role: "user", content: [{ type: "text", text: "count the files" }] },
    {
      role: "system",
      content: [
        { type: "text", text: "tools loaded" },
        { type: "tool_addition", name: "Glob" },
      ],
    },
    {
      role: "assistant",
      content: [
        { type: "thinking", thinking: "plan", signature: "sig" },
        { type: "tool_use", id: "t1", name: "Read", input: { path: "." } },
      ],
    },
    { role: "user", content: [{ type: "tool_result", tool_use_id: "t1", content: "a b c" }] },
    { role: "system", content: "a trailing reminder" },
  ],
});

describe("a Claude Code request reduced for a plain Messages server", () => {
  it("leaves only user and assistant turns, in order", () => {
    const out = adaptForEndpoint(captured());
    assert.deepEqual(
      out.messages.map((message) => message.role),
      ["user", "assistant", "user"],
    );
  });

  it("keeps a system message's text as a reminder after the next turn's tool results", () => {
    const out = adaptForEndpoint(captured());
    const turn = out.messages[2].content;
    assert.equal(turn[0].type, "tool_result", "tool results stay first, straight after the tool calls");
    assert.match(turn[1].text, /<system-reminder>\ntools loaded\n<\/system-reminder>/u);
    assert.match(turn[2].text, /a trailing reminder/u, "a trailing system message joins the last user turn");
  });

  it("drops what only Anthropic understands", () => {
    const out = adaptForEndpoint(captured());
    assert.equal(Object.hasOwn(out, "thinking"), false);
    assert.equal(Object.hasOwn(out, "context_management"), false);
    assert.equal(Object.hasOwn(out, "output_config"), false);
    const blocks = new Set(out.messages.flatMap((message) => message.content.map((block) => block.type)));
    assert.equal(blocks.has("thinking"), false);
    assert.equal(blocks.has("tool_addition"), false);
    assert.deepEqual(
      out.tools.map((tool) => tool.name),
      ["Read"],
      "a server-side tool with no schema goes",
    );
  });

  it("is applied to endpoints only", () => {
    const toEndpoint = rewriteBody(captured(), { name: "ml", kind: "endpoint", model: "qwen" }).body;
    assert.equal(toEndpoint.model, "qwen");
    assert.equal(
      toEndpoint.messages.some((message) => message.role === "system"),
      false,
    );
    assert.equal("metadata" in toEndpoint, false);
    const toZai = rewriteBody(captured(), { name: "glm", kind: "zai" }, { resolvedModel: "glm-5.4" }).body;
    assert.equal(
      toZai.messages.some((message) => message.role === "system"),
      true,
      "Z.ai takes the full shape",
    );
    const toSession = rewriteBody(captured(), { name: "session", kind: "session" }).body;
    assert.deepEqual(toSession.messages, captured().messages, "Anthropic gets the request as Claude Code sent it");
  });

  it("accepts string content and an empty tool list", () => {
    const out = adaptForEndpoint({
      model: "x",
      tools: [{ type: "bash_20250124", name: "bash" }],
      messages: [{ role: "user", content: "hi" }],
    });
    assert.equal("tools" in out, false);
    assert.deepEqual(out.messages, [{ role: "user", content: [{ type: "text", text: "hi" }] }]);
  });
});
