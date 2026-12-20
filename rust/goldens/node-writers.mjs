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

const out = new URL("../crates/zclaude-core/tests/goldens/", import.meta.url).pathname;
const home = await mkdtemp(path.join(tmpdir(), "zclaude-goldens-"));
const environment = { ...process.env, ZCLAUDE_HOME: home };
const { putRegistered } = await import("../../src/profiles/registry.js");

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
  const { loadRouterConfig, writeRouterConfig } = await import("../../src/router/config.js");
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
  const { observeUsage } = await import("../../src/usage/index.js");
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
  const { recordSession } = await import("../../src/sessions/store.js");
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
} finally {
  await rm(home, { recursive: true, force: true });
}
