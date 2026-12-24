// Writes the accounts lane's goldens through the Node version's own writers
// (never assembled by hand), step by step: each step is one writer call, and
// the bundle records the call and every file the whole tree held afterwards.
// The Rust test replays the calls with the Rust writers, at the same root and
// on the same clock, and compares the tree after every step.
// Run from the repository root: node rust/goldens/accounts-writers.mjs
import { createHash } from "node:crypto";
import { mkdir, readFile, readdir, readlink, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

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

const here = path.dirname(fileURLToPath(import.meta.url));
// The bundle records, per step, only what the step changed in the tree.
// The same root the Rust test uses: absolute paths land inside the files the writers name.
const root = path.resolve(here, "../../tmp/rust-spike/accounts-goldens/root");
const out = path.resolve(here, "accounts/bundle.json");
await rm(root, { recursive: true, force: true });
await mkdir(root, { recursive: true });

const environment = {
  ...process.env,
  HOME: path.join(root, "home"),
  ZCLAUDE_HOME: path.join(root, "zclaude"),
  // Keeps every Keychain call off the real one.
  ZCLAUDE_NO_KEYCHAIN: "1",
};
delete environment.CLAUDE_CONFIG_DIR;
delete environment.ZAI_API_KEY;

const registry = await import("../../legacy/node/src/profiles/registry.js");
const launch = await import("../../legacy/node/src/profiles/launch.js");
const store = await import("../../legacy/node/src/store.js");
const renew = await import("../../legacy/node/src/renew/state.js");
const identity = await import("../../legacy/node/src/credentials/identity.js");
const sync = await import("../../legacy/node/src/profiles/settings-sync.js");
const shadow = await import("../../legacy/node/src/profiles/shadow.js");

/**
Everything under the root: text files by relative path, links by relative path.
*/
async function snapshot() {
  const files = {};
  const links = {};
  async function walk(directory, relative) {
    const entries = await readdir(directory, { withFileTypes: true });
    for (const entry of entries) {
      const at = path.join(directory, entry.name);
      const name = relative ? `${relative}/${entry.name}` : entry.name;
      if (entry.isSymbolicLink()) {
        links[name] = await readlink(at);
      } else if (entry.isDirectory()) {
        if (!entry.name.endsWith(".lock")) await walk(at, name);
      } else if (entry.name !== "settings.base.stamp") {
        files[name] = await readFile(at, "utf8");
      }
    }
  }
  await walk(root, "");
  return { files, links };
}

const steps = [];
const changedSince = (now, before) => Object.fromEntries(Object.entries(now).filter(([k, v]) => before[k] !== v));
const removedSince = (now, before) => Object.keys(before).filter((k) => !Object.hasOwn(now, k));

/**
A delta against the tree the step before it left: files and links added or rewritten, and the ones removed.
*/
function changeTracker() {
  let previous = { files: {}, links: {} };
  return (tree) => {
    const changed = {
      files: changedSince(tree.files, previous.files),
      removed: removedSince(tree.files, previous.files),
      links: changedSince(tree.links, previous.links),
      linksRemoved: removedSince(tree.links, previous.links),
    };
    previous = tree;
    return changed;
  };
}
const delta = changeTracker();
const home = (name) => path.join(root, "zclaude", "profiles", name, "home");
const write = async (relative, text) => {
  const target = path.join(root, relative);
  await mkdir(path.dirname(target), { recursive: true });
  await writeFile(target, text);
};
async function step(op, run) {
  const detail = await run();
  // An input step records the text it laid down; lay it down before anything reads it.
  if (op.op === "writeFile" && typeof detail.text === "string") await write(op.path, detail.text);
  steps.push({ ...op, ...detail, tree: delta(await snapshot()) });
}

// ---------------------------------------------------------------- the inputs
// What the main setup already holds. These are inputs the writers read, written
// plainly; nothing below is a writer's output.
const settings = {
  env: { ANTHROPIC_API_KEY: "sk-must-not-cross", ZCLAUDE_SAY: "hi", ANTHROPIC_MODEL: "claude-z" },
  model: "claude-z",
  hooks: { SessionStart: [{ hooks: [{ type: "command", command: "echo hi" }] }] },
  permissions: { allow: ["Bash(ls)"] },
};
await step({ op: "writeFile", path: "home/.claude/.claude.json" }, async () => ({
  text:
    JSON.stringify(
      {
        hasCompletedOnboarding: false,
        lastOnboardingVersion: "2.1.0",
        theme: "dark",
        oauthAccount: { emailAddress: "default@example.com", accountUuid: "d1", organizationUuid: "d1o" },
        mcpServers: { ctx: { command: "npx", env: { CTX_TOKEN: "a-secret" } }, plain: { command: "uvx" } },
        projects: { "/Users/u/proj": { hasTrustDialogAccepted: true, allowedTools: ["Bash"] } },
      },
      undefined,
      2,
    ) + "\n",
}));
await step({ op: "writeFile", path: "home/.claude/settings.json" }, async () => ({
  text: `${JSON.stringify(settings, undefined, 2)}\n`,
}));
await step({ op: "writeFile", path: "home/.claude/skills/common/SKILL.md" }, async () => ({
  text: "# common\n",
}));
await step({ op: "writeFile", path: "home/.claude/CLAUDE.md" }, async () => ({
  text: "global rules\n",
}));

// ------------------------------------------------------------ the profiles
await step(
  {
    op: "createProfile",
    args: { name: "Work", provider: "anthropic", share: { config: true, history: true }, mcp: true, trust: true },
  },
  async () => {
    const { record } = await launch.createProfile({
      name: "Work",
      provider: "anthropic",
      share: { config: true, history: true },
      mcp: true,
      trust: true,
      env: environment,
    });
    return { dir: record.dir };
  },
);
await step(
  { op: "createProfile", args: { name: "zai", provider: "zai", share: { config: true, history: false } } },
  async () => {
    const { record } = await launch.createProfile({
      name: "zai",
      provider: "zai",
      share: { config: true, history: false },
      env: environment,
    });
    return { dir: record.dir };
  },
);
await step(
  {
    op: "putRegistered",
    entry: {
      name: "ml",
      provider: "vllm",
      // The step's record must be what the call below ran: a LAN model server on plain http.
      // eslint-disable-next-line sonarjs/no-clear-text-protocols, unicorn/prefer-https
      url: "http://ml.example.lan:8003/",
      network: "lan",
      model: { id: " qwen-local ", contextWindow: 131_072, tools: true },
      equivalent: "haiku",
    },
  },
  async () => {
    const record = await registry.putRegistered(
      {
        name: "ml",
        provider: "vllm",
        // eslint-disable-next-line sonarjs/no-clear-text-protocols, unicorn/prefer-https
        url: "http://ml.example.lan:8003/",
        network: "lan",
        model: { id: " qwen-local ", contextWindow: 131_072, tools: true },
        equivalent: "haiku",
      },
      environment,
    );
    return { dir: record.dir };
  },
);
await step(
  {
    op: "saveCredential",
    profile: "zai",
    credential: { apiKey: "id.deadbeefsecret", email: "me@z.ai", userId: "u-1", keyName: "zclaude", source: "oauth" },
  },
  async () => {
    const { location } = await store.saveCredential(
      { apiKey: "id.deadbeefsecret", email: "me@z.ai", userId: "u-1", keyName: "zclaude", source: "oauth" },
      { env: environment, platform: "linux", profile: "zai" },
    );
    return { location };
  },
);
const binding = {
  accountUuid: "a1",
  organizationUuid: "o1",
  email: "me@example.com",
  organization: "Example Inc",
  boundAt: "2026-12-01T00:00:00.000Z",
};
await step({ op: "patchRegistered", name: "work", patch: { account: binding } }, async () => {
  const next = await registry.patchRegistered("work", { account: binding }, environment);
  return { dir: next.dir };
});
await step({ op: "writeFile", path: "zclaude/profiles/work/home/.credentials.json" }, async () => ({
  text: `${JSON.stringify(
    {
      claudeAiOauth: {
        accessToken: "at-1",
        refreshToken: "rt-1",
        expiresAt: FIXED_NOW + 3_600_000,
        refreshTokenExpiresAt: FIXED_NOW + 86_400_000,
        subscriptionType: "max",
        rateLimitTier: "default_claude_max_5x",
        scopes: ["user:inference"],
      },
    },
    undefined,
    2,
  )}\n`,
}));
const account = {
  emailAddress: "me@example.com",
  accountUuid: "a1",
  organizationUuid: "o1",
  organizationName: "Example Inc",
};
await step({ op: "writeIdentityBlock", dir: home("work"), account }, async () => {
  const written = await identity.writeIdentityBlock(identity.configFileIn(home("work")), account);
  return { keys: written.keys };
});
await step({ op: "keepShadow", profile: "work" }, async () => {
  const record = await registry.getRegistered("work", environment);
  return { outcome: await shadow.keepShadow(record, { env: environment, platform: "linux" }) };
});

// ------------------------------------------------------------- the settings
const workRoot = path.join(root, "zclaude", "profiles", "work");
await step({ op: "syncSettings", profile: "work", provider: "anthropic" }, async () => {
  const done = await sync.syncSettings({
    defaultDir: path.join(root, "home", ".claude"),
    configDir: home("work"),
    profileRootDir: workRoot,
    provider: "anthropic",
  });
  return { folded: done.folded, error: done.error };
});
// A change made inside the profile (a /permissions change there), then a sync
// that folds it back into the main settings.
await step({ op: "writeFile", path: "zclaude/profiles/work/home/settings.json" }, async () => {
  const text = await readFile(path.join(home("work"), "settings.json"), "utf8");
  const current = JSON.parse(text);
  current.permissions.allow.push("Read");
  current.env.FROM_THE_PROFILE = "yes";
  return { text: `${JSON.stringify(current, undefined, 2)}\n` };
});
await step({ op: "syncSettings", profile: "work", provider: "anthropic" }, async () => {
  const done = await sync.syncSettings({
    defaultDir: path.join(root, "home", ".claude"),
    configDir: home("work"),
    profileRootDir: workRoot,
    provider: "anthropic",
  });
  return { folded: done.folded, error: done.error };
});
// A Z.ai profile never takes the model keys nor the auth keys from the main file.
await step({ op: "syncSettings", profile: "zai", provider: "zai" }, async () => {
  const done = await sync.syncSettings({
    defaultDir: path.join(root, "home", ".claude"),
    configDir: home("zai"),
    profileRootDir: path.join(root, "zclaude", "profiles", "zai"),
    provider: "zai",
  });
  return { folded: done.folded, error: done.error };
});
const inject = { ANTHROPIC_BASE_URL: "http://127.0.0.1:34317", ANTHROPIC_AUTH_TOKEN: "zcr_test" };
await step({ op: "writeInjectSettings", profileRoot: "zclaude/profiles/work", inject }, async () => ({
  path: await sync.writeInjectSettings({ profileRootDir: workRoot, inject }),
}));

// ------------------------------------------------------ rename, state, renew
await step({ op: "renameRegistered", from: "work", to: "acme" }, async () => {
  const renamed = await registry.renameRegistered("work", "acme", environment);
  return { dir: renamed.dir };
});
await step({ op: "writeState", patch: { lastProfile: "acme" } }, async () => {
  await store.writeState({ lastProfile: "acme" }, environment);
  return {};
});
// eslint-disable-next-line unicorn/no-null -- the stored login carries `since: null, previous: null` (a login with no history); undefined would drop both fields from state.json
const defaultLogin = { key: "a1/o1", label: "me@example.com · Example Inc", since: null, previous: null };
await step({ op: "writeState", patch: { defaultLogin } }, async () => {
  await store.writeState({ defaultLogin }, environment);
  return {};
});
const renewState = {
  lastRun: "2026-12-20T08:00:00.000Z",
  results: { acme: { ok: true, at: "2026-12-20T08:00:00.000Z" }, zai: { ok: false } },
  quarantined: { zai: { fingerprint: "deadbeefdeadbeef", at: "2026-12-19T00:00:00.000Z" } },
  rotates: true,
};
await step({ op: "writeRenewState", state: renewState }, async () => {
  await renew.writeRenewState(renewState, environment);
  return {};
});
await step({ op: "forgetRenew", name: "zai" }, async () => {
  const next = renew.withoutProfile(await renew.readRenewState(environment), "zai");
  await renew.writeRenewState(next, environment);
  return {};
});
await step({ op: "removeRegistered", name: "ml" }, async () => ({
  removed: await registry.removeRegistered("ml", environment),
}));
// The shadow goes with the profile's login.
await step({ op: "forgetShadow", profile: "acme" }, async () => {
  const record = await registry.getRegistered("acme", environment);
  await shadow.forgetShadow(record, { env: environment, platform: "linux" });
  return {};
});
await step({ op: "deleteCredential", profile: "zai" }, async () => {
  const deleted = await store.deleteCredential({ env: environment, platform: "linux", profile: "zai" });
  return { removed: deleted.removed };
});

// A profile that shares an item but holds a real copy of it (a detached link,
// after Claude Code replaced the link by a rename) has the copy folded into the
// shared one and the link restored, conflicts set aside, as Node does.
const share = await import("../../legacy/node/src/profiles/share.js");
const relinkZai = async () => {
  const record = await registry.getRegistered("zai", environment);
  const linked = await share.linkShares({
    defaultDir: path.join(root, "home", ".claude"),
    configDir: record.dir,
    share: record.share,
  });
  return { linked: linked.linked, adopted: linked.adopted, occupied: linked.occupied, kept: linked.kept };
};
// Claude Code's rename put a real directory where the link was.
await step({ op: "detach", profile: "zai", item: "skills" }, async () => {
  const record = await registry.getRegistered("zai", environment);
  await rm(path.join(record.dir, "skills"));
  await mkdir(path.join(record.dir, "skills"));
  return { dir: record.dir };
});
await step({ op: "writeFile", path: "zclaude/profiles/zai/home/skills/mine/SKILL.md" }, async () => ({
  text: "# mine\n",
}));
await step({ op: "linkShares", profile: "zai", share: { config: true, history: false } }, relinkZai);
// A file that differs on both sides is kept aside rather than merged.
await step({ op: "detach", profile: "zai", item: "skills" }, async () => {
  const record = await registry.getRegistered("zai", environment);
  await rm(path.join(record.dir, "skills"));
  await mkdir(path.join(record.dir, "skills"));
  return { dir: record.dir };
});
await step({ op: "writeFile", path: "zclaude/profiles/zai/home/skills/common/SKILL.md" }, async () => ({
  text: "# the profile's own\n",
}));
await step({ op: "writeFile", path: "zclaude/profiles/zai/home/skills/other/NOTE.md" }, async () => ({
  text: "only here\n",
}));
await step({ op: "linkShares", profile: "zai", share: { config: true, history: false } }, relinkZai);

const bundle = { root, fixedNow: FIXED_NOW, steps };
await mkdir(path.dirname(out), { recursive: true });
// The test puts back what depends on the checkout: its root, and the name made from the profile's folder.
const tag = createHash("sha256").update(home("work")).digest("hex").slice(0, 8);
const text = JSON.stringify(bundle, undefined, 2).replaceAll(root, "<root>").replaceAll(tag, "<tag of work>");
await writeFile(out, `${text}\n`);
console.log(`wrote ${steps.length} steps to ${out}`);
