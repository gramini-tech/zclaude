/* eslint-disable n/no-unsupported-features/node-builtins -- a developer script run on the current Node, never shipped */
// Writes the goldens the Rust crates are tested against, through the Node
// version's own writers (never assembled by hand), into a scratch home.
// Run from the repository root: node rust/goldens/node-writers.mjs
import { copyFile, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";

// A fixed clock, so a rerun writes the same bytes (the registry stamps createdAt).
const FIXED_NOW = Date.parse("2026-12-20T09:00:00.000Z");
const RealDate = Date;
// eslint-disable-next-line unicorn/no-global-object-property-assignment -- the goldens need Node's writers on a fixed clock
globalThis.Date = class extends RealDate {
  static now() {
    return FIXED_NOW;
  }
  constructor(...parts) {
    super(...(parts.length > 0 ? parts : [FIXED_NOW]));
  }
};

const out = new URL("model/", import.meta.url).pathname;
const home = await mkdtemp(path.join(tmpdir(), "zclaude-goldens-"));
const environment = { ...process.env, ZCLAUDE_HOME: home };
const { putRegistered } = await import("../../legacy/node/src/profiles/registry.js");

try {
  await putRegistered(
    {
      name: "gramini",
      provider: "anthropic",
      dir: "/Users/u/.zclaude/profiles/gramini/home",
      share: { history: false },
      account: {
        accountUuid: "a-1",
        organizationUuid: "o-1",
        email: "me@example.com",
        organization: "Example Inc",
        boundAt: "2026-12-01T00:00:00.000Z",
      },
    },
    environment,
  );
  await putRegistered(
    { name: "chinese", provider: "zai", label: "GLM", dir: "/Users/u/.zclaude/profiles/chinese/home" },
    environment,
  );
  await putRegistered(
    {
      name: "ml",
      provider: "vllm",
      // A local server on the LAN is plain HTTP; the registry keeps the URL as given.
      // eslint-disable-next-line sonarjs/no-clear-text-protocols, unicorn/prefer-https
      url: "http://ml.example.lan:8003/",
      network: "vpn",
      model: { id: " qwen-local ", contextWindow: 131_072, tools: true },
      equivalent: "haiku",
    },
    environment,
  );
  await putRegistered({ name: "2", provider: "anthropic", dir: "/srv/two/./home/" }, environment);
  await copyFile(path.join(home, "profiles.json"), path.join(out, "profiles.json"));
  console.log(`wrote ${path.join(out, "profiles.json")}`);

  // router.json: each input read by loadRouterConfig and written back by
  // writeRouterConfig; the warnings beside it, with the scratch path as <path>.
  const { loadRouterConfig, writeRouterConfig } = await import("../../legacy/node/src/router/config.js");
  const tables = path.join(out, "router");
  const table = path.join(home, "router.json");
  for (const name of ["custom", "old", "broken", "array", "missing"]) {
    await rm(table, { force: true });
    if (name !== "missing") await copyFile(path.join(tables, `${name}.in.json`), table);
    const loaded = await loadRouterConfig({ env: environment });
    await writeRouterConfig(loaded.config, { env: environment });
    await copyFile(table, path.join(tables, `${name}.out.json`));
    const warnings = loaded.warnings.map((line) => line.replaceAll(table, "<path>"));
    const summary = { exists: loaded.exists, ok: loaded.ok, warnings };
    await writeFile(path.join(tables, `${name}.result.json`), `${JSON.stringify(summary, undefined, 2)}\n`);
  }
  console.log(`wrote ${tables}`);

  // usage.json: a reading folded in by observeUsage (a Z.ai record, so no
  // identity file is read), a reading older than the cached one, and a cache
  // of another version.
  const { observeUsage } = await import("../../legacy/node/src/usage/index.js");
  const usageDirectory = path.join(out, "usage");
  const usage = path.join(home, "usage.json");
  const record = { provider: "zai", name: "chinese" };
  const reading = (fetchedAt) => ({
    fiveHour: { pct: 42, resetsAt: "2026-12-20T14:00:00.000Z" },
    weekly: { pct: 15, resetsAt: undefined },
    status: "allowed",
    fetchedAt,
  });
  const usageCases = [
    ["observed", path.join(usageDirectory, "seed.json"), 1_797_760_000_000],
    ["skipped", path.join(usageDirectory, "seed.json"), 1],
    ["from-v1", undefined, 1_797_760_000_000],
  ];
  for (const [name, seed, fetchedAt] of usageCases) {
    await rm(usage, { force: true });
    if (seed) await copyFile(seed, usage);
    else await writeFile(usage, '{"version": 1, "accounts": {"x": {}}}\n');
    await observeUsage(record, reading(fetchedAt), { env: environment, now: fetchedAt });
    await copyFile(usage, path.join(usageDirectory, `${name}.out.json`));
  }
  console.log(`wrote ${usageDirectory}`);

  // sessions/<id>.json: a record as Node's launcher writes it (describeSession's
  // fields, then the child's pid and start token).
  const { recordSession } = await import("../../legacy/node/src/sessions/store.js");
  const fields = {
    profile: "gramini",
    account: "me@example.com",
    accountKey: "a-1/o-1",
    configDir: "/Users/u/.zclaude/profiles/gramini/home",
    cwd: "/work",
    routed: true,
    pid: 4242,
    startToken: "Sat Dec 20 10:00:00 2026",
  };
  const id = "6f1c1e0a-0000-4000-8000-000000000001";
  await recordSession(fields, { env: environment, now: 1_797_757_200_000, id });
  await copyFile(path.join(home, "sessions", `${id}.json`), path.join(out, "sessions", "record.json"));
  console.log("wrote sessions/record.json");

  // The router's classifier and conversation key, on bodies chosen for their
  // edges: a [1m] model, a non-Claude id, a surrogate pair split at the
  // 8192-unit cut, a one-hour cache marker nested in a tool result, repeated betas.
  const routerGoldens = new URL("router/", import.meta.url).pathname;
  const { classifyRequest } = await import("../../legacy/node/src/router/classify.js");
  const { cacheTtlOf, conversationKey } = await import("../../legacy/node/src/router/affinity.js");
  const longSystem = `${"x".repeat(8191)}\u{1F600}tail`;
  const bodies = [
    { model: " Claude-Opus-5[1M] ", system: "s", messages: [{ role: "user", content: "hi" }] },
    { model: "glm-5.4", tools: [{ name: "Bash" }, { name: "" }, { nameless: 1 }] },
    {
      model: "claude-sonnet-5",
      system: [{ type: "text", text: longSystem }, { type: "text" }],
      messages: [
        { role: "assistant", content: "x" },
        { role: "user", content: [{ type: "image" }, { type: "text", text: "first" }] },
        {
          role: "user",
          content: [{ type: "tool_result", content: [{ type: "text", text: "r", cache_control: { ttl: "1h" } }] }],
        },
      ],
    },
    { model: "claude-3-haiku", messages: "not a list" },
    {},
  ];
  const betas = ["oauth-2025-04-20, x", "x,oauth-2025-04-20, ,y"];
  const classified = bodies.map((body) => {
    const request = classifyRequest(body, { betas });
    return {
      body,
      klass: request.klass,
      normalized: request.normalized,
      oneMillion: request.oneMillion,
      betas: request.betas,
      toolNames: request.toolNames,
      key: conversationKey(request),
      cacheTtlMs: cacheTtlOf(body),
    };
  });
  await writeFile(path.join(routerGoldens, "classify.json"), `${JSON.stringify(classified, undefined, 2)}\n`);

  // Ledger rows as record() keeps them and appendLedgerEntry() writes them.
  const { createLedger } = await import("../../legacy/node/src/router/ledger.js");
  const { appendLedgerEntry } = await import("../../legacy/node/src/router/ledger-file.js");
  const ledger = createLedger();
  const entries = [
    {
      at: 1,
      klass: "opus",
      target: "session",
      via: "own login",
      kind: "session",
      session: "gramini",
      status: 200,
      ms: 12.6,
    },
    {
      at: 2,
      klass: "sonnet",
      target: "alternates",
      via: "chinese",
      kind: "zai",
      attempts: 2,
      model: "glm-5.4",
      status: 200,
      ms: 900,
      usage: { input: 5, output: 6, cacheRead: 7, cacheCreation: 8 },
      unchecked: true,
      bytes: 999,
    },
    { at: 3, klass: "sonnet", status: 200, commandCheck: true, moved: true, crossOrg: true, dropped: 2, error: "x" },
    { at: 4, klass: "haiku", target: undefined, status: 503, ms: 1, error: "every target refused", dropped: 0 },
  ];
  for (const entry of entries) {
    ledger.record(entry);
    await appendLedgerEntry(ledger.recent(1)[0], { env: environment });
  }
  await copyFile(path.join(home, "router", "ledger.jsonl"), path.join(routerGoldens, "ledger.jsonl"));
  await writeFile(path.join(routerGoldens, "ledger-input.json"), `${JSON.stringify(entries, undefined, 2)}\n`);
  // classifyFailure and readQuotaHeaders over every row of the decision table,
  // on a fixed clock with Math.random pinned at 0.5.
  const { classifyFailure, readQuotaHeaders } = await import("../../legacy/node/src/router/retry.js");
  const realRandom = Math.random;
  Math.random = () => 0.5;
  const now = 1_797_760_000_000;
  const quota = {
    "anthropic-ratelimit-unified-5h-utilization": "0.5",
    "anthropic-ratelimit-unified-7d-utilization": "0.3",
  };
  const cases = [
    { status: 0, error: "connect ECONNREFUSED", sameTargetAttempts: 0 },
    { status: 0, error: "connect ECONNREFUSED", sameTargetAttempts: 1 },
    { status: 200 },
    { status: 401, sameTargetAttempts: 0 },
    { status: 403, sameTargetAttempts: 1 },
    { status: 429, headers: { ...quota, "anthropic-ratelimit-unified-status": "rejected", "retry-after": "5" } },
    {
      status: 429,
      headers: {
        ...quota,
        "anthropic-ratelimit-unified-5h-status": "exhausted",
        "anthropic-ratelimit-unified-5h-reset": "1797768000",
      },
    },
    {
      status: 429,
      headers: {
        "anthropic-ratelimit-unified-5h-utilization": "1",
        "anthropic-ratelimit-unified-5h-reset": "1797768000",
      },
    },
    { status: 429, headers: { "retry-after": "120" } },
    { status: 429, bodyText: '{"error":{"message":"Usage limit reached"}}' },
    { status: 429, headers: { "retry-after": "3" }, sameTargetAttempts: 0 },
    { status: 429, headers: { "retry-after": "3" }, sameTargetAttempts: 2 },
    { status: 429, headers: { "anthropic-ratelimit-unified-5h-utilization": "0.5" } },
    { status: 429 },
    { status: 429, headers: { "retry-after": new Date(now + 30_000).toUTCString() } },
    { status: 529, sameTargetAttempts: 0 },
    { status: 503, sameTargetAttempts: 1 },
    { status: 400 },
    { status: 501 },
  ];
  const decided = cases.map((input) => ({
    input,
    decision: classifyFailure({
      status: input.status,
      headers: new Headers(input.headers ?? {}),
      bodyText: input.bodyText ?? "",
      error: input.error ? new Error(input.error) : undefined,
      sameTargetAttempts: input.sameTargetAttempts ?? 0,
      now,
    }),
  }));
  const observed = [
    {
      "anthropic-ratelimit-unified-5h-utilization": "0.42",
      "anthropic-ratelimit-unified-5h-reset": "1797768000.5",
      "anthropic-ratelimit-unified-7d-utilization": "15",
    },
    { "retry-after": "3" },
  ].map((headers) => ({ headers, quota: readQuotaHeaders(new Headers(headers), now) ?? undefined }));
  Math.random = realRandom;

  // The local page's favicon, drawn by Node's logo code (its one writer), for the
  // Rust router to embed (it has no Node at run time).
  const { faviconSvg } = await import("../../legacy/node/src/ui/logo.js");
  await writeFile(new URL("../assets/favicon.svg", import.meta.url).pathname, faviconSvg());
  const retryGolden = { now, decided, observed };
  await writeFile(path.join(routerGoldens, "retry.json"), `${JSON.stringify(retryGolden, undefined, 2)}\n`);
  console.log(`wrote ${routerGoldens}`);
} finally {
  await rm(home, { recursive: true, force: true });
}
