// Writes the goldens the zclaude-ops crate is tested against, through the Node
// version's own writers (never assembled by hand), into rust/crates/zclaude-ops/goldens/.
// Everything runs in a scratch home with a scratch HOME, so nothing real is touched.
// Run from the repository root: node rust/goldens/ops-writers.mjs
import { execFile } from "node:child_process";
import { copyFile, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { promisify } from "node:util";
import { tmpdir } from "node:os";
import path from "node:path";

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

const out = new URL("ops/", import.meta.url).pathname;
await mkdir(out, { recursive: true });
const scratch = await mkdtemp(path.join(tmpdir(), "zclaude-ops-goldens-"));
const freshHome = async (name) => {
  const root = path.join(scratch, name);
  await mkdir(path.join(root, "home"), { recursive: true });
  return { root, env: { ...process.env, HOME: root, ZCLAUDE_HOME: path.join(root, "home"), ZCLAUDE_NO_KEYCHAIN: "1" } };
};
const copy = (from, to) => copyFile(from, path.join(out, to));

try {
  // accounts.json: `use`, two pins, then one pin cleared.
  const { setActive, setPin } = await import("../../legacy/node/src/active.js");
  const accounts = await freshHome("accounts");
  await setActive("gramini", accounts.env);
  await setPin("/work/alpha", "gramini", accounts.env);
  await setPin("/work/beta", "claude", accounts.env);
  await copy(path.join(accounts.env.ZCLAUDE_HOME, "accounts.json"), "accounts.json");
  // eslint-disable-next-line unicorn/no-null -- the CLI clears a pin with null (src/account-commands.js); the golden is the file that call leaves
  await setPin("/work/alpha", null, accounts.env);
  await copy(path.join(accounts.env.ZCLAUDE_HOME, "accounts.json"), "accounts.cleared.json");

  // settings: the mode line on an empty home, and on a file that has other lines (kept) and an old mode line (replaced in place).
  const { setPermissionMode } = await import("../../legacy/node/src/settings.js");
  const empty = await freshHome("settings-empty");
  await setPermissionMode("edits", empty.env);
  await copy(path.join(empty.env.ZCLAUDE_HOME, "settings"), "settings");
  const filled = await freshHome("settings-filled");
  const settings = path.join(filled.env.ZCLAUDE_HOME, "settings");
  const before =
    '# mine\nZCLAUDE_MODEL=glm-5.4\nexport ZCLAUDE_PERMISSION_MODE=bypass # old\nZCLAUDE_PERMISSION_MODE=auto\nOTHER="a b"\n';
  await writeFile(settings, before);
  await writeFile(path.join(out, "settings.filled.before"), before);
  await setPermissionMode("auto", filled.env);
  await copy(settings, "settings.filled.after");
  await setPermissionMode("claude", filled.env);
  await copy(settings, "settings.filled.claude");

  // off: routing on and balanced, shims never installed; the marker and the route table before and after.
  const { cmdOff } = await import("../../legacy/node/src/kill-switch.js");
  const { loadRouterConfig, writeRouterConfig } = await import("../../legacy/node/src/router/config.js");
  const off = await freshHome("off");
  const loaded = await loadRouterConfig({ env: off.env });
  await writeRouterConfig({ ...loaded.config, enabled: true, anthropic: "balanced" }, { env: off.env });
  await copy(path.join(off.env.ZCLAUDE_HOME, "router.json"), "router.before-off.json");
  const quiet = process.stdout.write.bind(process.stdout);
  process.stdout.write = () => true;
  await cmdOff({ env: off.env, options: { json: true }, platform: "linux" });
  process.stdout.write = quiet;
  await copy(path.join(off.env.ZCLAUDE_HOME, "off"), "off");
  await copy(path.join(off.env.ZCLAUDE_HOME, "router.json"), "router.after-off.json");

  // usage.json: one Anthropic account looked up (answered 200), and one throttled (429, Retry-After 90).
  const { usageForAll } = await import("../../legacy/node/src/usage/index.js");
  const identity = { accountUuid: "a-1", organizationUuid: "o-1", email: "me@example.com" };
  const payload = {
    five_hour: { utilization: 42.5, resets_at: "2026-12-20T12:00:00.123456+00:00" },
    seven_day: { utilization: 7, resets_at: "2026-12-25T00:00:00+00:00" },
    limits: [{ kind: "weekly_scoped", percent: 3.5, severity: "warning", scope: { model: { display_name: "Opus" } } }],
    extra_usage: {
      is_enabled: true,
      currency: "USD",
      decimal_places: 2,
      monthly_limit: 5000,
      used_credits: 1250,
      utilization: 25,
    },
  };
  await writeFile(path.join(out, "usage-response.json"), `${JSON.stringify(payload, undefined, 2)}\n`);
  const lookup = async (name, respond) => {
    const home = await freshHome(name);
    const workHome = path.join(home.root, "work-home");
    await mkdir(workHome, { recursive: true });
    await writeFile(path.join(workHome, ".claude.json"), JSON.stringify({ oauthAccount: identity }));
    const secret = JSON.stringify({
      claudeAiOauth: { accessToken: "tok-test", refreshToken: "ref-test", expiresAt: FIXED_NOW + 3_600_000 },
    });
    const record = {
      name: "work",
      provider: "anthropic",
      dir: workHome,
      probe: { identity, credential: "keychain", secret },
    };
    await usageForAll([record], { env: home.env, now: FIXED_NOW, fetchImpl: async () => respond() });
    await copy(path.join(home.env.ZCLAUDE_HOME, "usage.json"), `usage.${name}.json`);
  };
  // eslint-disable-next-line n/no-unsupported-features/node-builtins -- a developer script on whatever Node runs it (never shipped); the core ignores Response the same way
  await lookup("ok", () => Response.json(payload, { status: 200 }));
  // eslint-disable-next-line n/no-unsupported-features/node-builtins -- a developer script on whatever Node runs it (never shipped); the core ignores Response the same way
  await lookup("throttled", () => new Response("{}", { status: 429, headers: { "retry-after": "90" } }));
  // The usage table: Node's own `usage` output for a home with a busy account (two names on it), a signed-out
  // one, a Z.ai profile and a local server, read from a cache filled just before (so no network is asked).
  const table = await freshHome("table");
  const real = RealDate.now();
  const names = [
    ["work", "a-1", "o-1"],
    ["twin", "a-1", "o-1"],
    ["other", "a-2", "o-2"],
  ];
  const { putRegistered } = await import("../../legacy/node/src/profiles/registry.js");
  for (const [name, account, organization] of names) {
    const profileHome = path.join(table.root, "profiles", name, "home");
    await mkdir(profileHome, { recursive: true });
    await writeFile(
      path.join(profileHome, ".claude.json"),
      JSON.stringify({
        oauthAccount: { accountUuid: account, organizationUuid: organization, emailAddress: `${name}@example.com` },
      }),
    );
    await putRegistered({ name, provider: "anthropic", dir: profileHome }, table.env);
  }
  await putRegistered(
    { name: "chinese", provider: "zai", dir: path.join(table.root, "profiles", "chinese", "home") },
    table.env,
  );
  await putRegistered(
    {
      name: "ml",
      provider: "vllm",
      url: "https://ml.example.lan:8003/",
      network: "vpn",
      model: { id: "q", contextWindow: 1000, tools: true },
      equivalent: "haiku",
    },
    table.env,
  );
  const busy = {
    ...payload,
    five_hour: { utilization: 91, resets_at: new RealDate(real + 5_400_000).toISOString() },
    seven_day: { utilization: 64, resets_at: new RealDate(real + 3 * 86_400_000 + 4 * 3_600_000).toISOString() },
  };
  const worker = { name: "work", provider: "anthropic", dir: path.join(table.root, "profiles", "work", "home") };
  const secret = JSON.stringify({
    claudeAiOauth: { accessToken: "tok-test", refreshToken: "ref-test", expiresAt: real + 3_600_000 },
  });
  const probe = { identity: { accountUuid: "a-1", organizationUuid: "o-1" }, credential: "keychain", secret };
  await usageForAll([{ ...worker, probe }], {
    env: table.env,
    now: real,
    // eslint-disable-next-line n/no-unsupported-features/node-builtins -- a developer script on whatever Node runs it (never shipped); the core ignores Response the same way
    fetchImpl: async () => Response.json(busy, { status: 200 }),
  });
  const cli = (...arguments_) =>
    promisify(execFile)("node", ["legacy/node/bin/zclaude.js", ...arguments_], {
      env: { ...table.env, NO_COLOR: "1" },
    });
  await cli("use", "work");
  const listing = await cli("account", "list", "--usage", "--json");
  const listed = JSON.parse(listing.stdout);
  // The rows without their reading, and the readings by name.
  const rows = listed.map((row) => Object.fromEntries(Object.entries(row).filter(([key]) => key !== "usage")));
  const withUsage = listed.filter((row) => row.usage);
  const readings = Object.fromEntries(withUsage.map((row) => [row.name, row.usage]));
  await writeFile(path.join(out, "usage.rows.json"), `${JSON.stringify(rows, undefined, 2)}\n`);
  await writeFile(path.join(out, "usage.readings.json"), `${JSON.stringify(readings, undefined, 2)}\n`);
  const usageTable = await cli("usage");
  await writeFile(path.join(out, "usage.table.txt"), usageTable.stdout);
  // The clock the table's countdowns were measured against.
  await writeFile(path.join(out, "usage.now"), `${real}\n`);
  console.log(`wrote ${out}`);
} finally {
  await rm(scratch, { recursive: true, force: true });
}
