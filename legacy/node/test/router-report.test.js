// Where the requests went, added up.

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { formatSummary, summarise } from "../src/router/report.js";

const usage = (input, output, cacheRead = 0) => ({ input, output, cacheRead });

describe("summarising the ledger", () => {
  const entries = [
    {
      klass: "opus",
      target: "session",
      via: "own login",
      model: "claude-opus-5",
      status: 200,
      ms: 1000,
      usage: usage(10, 5, 100),
    },
    {
      klass: "opus",
      target: "session",
      via: "own login",
      model: "claude-opus-5",
      status: 200,
      ms: 2000,
      usage: usage(20, 6),
    },
    { klass: "sonnet", target: "alternates", via: "vllm", model: "qwen", status: 200, ms: 500, usage: usage(7, 3) },
    // Tried the endpoint, it refused, the session answered: one entry, two attempts.
    {
      klass: "sonnet",
      target: "session",
      via: "own login",
      model: "claude-sonnet-5",
      status: 200,
      ms: 900,
      attempts: 2,
      usage: usage(4, 4),
    },
    { klass: "haiku", target: "glm", via: "glm-account", model: "glm-flash", status: 429, ms: 100 },
    { klass: "unknown", target: null, status: 503, ms: 0, model: null },
  ];

  it("groups by class, who answered and model, with the sums per group", () => {
    const { rows, requests, failed } = summarise(entries);
    assert.equal(requests, 6);
    assert.equal(failed, 2);
    const opus = rows.find((row) => row.klass === "opus");
    assert.deepEqual(
      { requests: opus.requests, input: opus.input, output: opus.output, cacheRead: opus.cacheRead, ms: opus.ms },
      { requests: 2, input: 30, output: 11, cacheRead: 100, ms: 3000 },
    );
  });

  it("names who answered by `via` when there is one, and the target otherwise", () => {
    const { rows, answeredBy } = summarise(entries);
    assert.ok(rows.some((row) => row.klass === "sonnet" && row.answeredBy === "vllm"));
    assert.ok(answeredBy.includes("own login"));
    assert.ok(answeredBy.includes("(nobody)"), "a request no one could take is still counted");
    assert.ok(!answeredBy.includes("alternates"), "the table entry is not who answered");
  });

  it("splits one class across the places it went", () => {
    const sonnet = summarise(entries).rows.filter((row) => row.klass === "sonnet");
    assert.deepEqual(
      sonnet.map((row) => row.answeredBy).toSorted((a, b) => a.localeCompare(b)),
      ["own login", "vllm"],
    );
  });

  it("counts a request whose chain moved on", () => {
    const row = summarise(entries).rows.find((one) => one.model === "claude-sonnet-5");
    assert.equal(row.moved, 1);
  });

  it("counts anything outside 2xx as failed", () => {
    const row = summarise(entries).rows.find((one) => one.klass === "haiku");
    assert.equal(row.failed, 1);
  });

  it("orders the classes fable, opus, sonnet, haiku, unknown, then busiest first", () => {
    const { rows } = summarise([
      { klass: "haiku", target: "a", status: 200, ms: 1, model: "m" },
      { klass: "unknown", target: "a", status: 200, ms: 1, model: "m" },
      { klass: "sonnet", target: "a", status: 200, ms: 1, model: "m1" },
      { klass: "sonnet", target: "b", status: 200, ms: 1, model: "m2" },
      { klass: "sonnet", target: "b", status: 200, ms: 1, model: "m2" },
      { klass: "fable", target: "a", status: 200, ms: 1, model: "m" },
      { klass: "opus", target: "a", status: 200, ms: 1, model: "m" },
    ]);
    assert.deepEqual(
      rows.map((row) => `${row.klass}:${row.answeredBy}`),
      ["fable:a", "opus:a", "sonnet:b", "sonnet:a", "haiku:a", "unknown:a"],
    );
  });

  it("is empty for nothing", () => {
    assert.deepEqual(summarise([]), { requests: 0, failed: 0, answeredBy: [], rows: [] });
  });
});

describe("formatting the summary", () => {
  it("says so when nothing was routed", () => {
    assert.deepEqual(formatSummary(summarise([])), ["Nothing routed yet."]);
  });

  it("heads with the counts and who answered, and a line per row with tokens and notes", () => {
    const lines = formatSummary(
      summarise([
        {
          klass: "sonnet",
          target: "alternates",
          via: "vllm",
          model: "qwen",
          status: 200,
          ms: 2000,
          attempts: 2,
          usage: usage(7, 3, 50),
        },
        {
          klass: "sonnet",
          target: "alternates",
          via: "vllm",
          model: "qwen",
          status: 500,
          ms: 1000,
          usage: usage(1, 1),
        },
      ]),
    );
    assert.equal(lines[0], "2 requests, answered by vllm; 1 failed:");
    assert.equal(lines.length, 2);
    assert.match(lines[1], /sonnet\s+vllm\s+qwen\s+2×\s+8 in \/ 4 out \/ 50 cached\s+3s\s+\(1 failed, 1 moved on\)/u);
  });

  it("uses the singular for one request and leaves out the notes when there are none", () => {
    const [head, row] = formatSummary(
      summarise([
        {
          klass: "opus",
          target: "session",
          via: "own login",
          model: "claude-opus-5",
          status: 200,
          ms: 400,
          usage: usage(1, 2),
        },
      ]),
    );
    assert.equal(head, "1 request, answered by own login:");
    assert.doesNotMatch(row, /\(|cached/u);
  });

  it("shows a missing model as a dash", () => {
    const [, row] = formatSummary(summarise([{ klass: "unknown", target: null, status: 503, ms: 0, model: null }]));
    assert.match(row, /\(nobody\)\s+-\s/u);
  });
});
