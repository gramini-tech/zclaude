import assert from "node:assert/strict";
import { lstat, mkdir, readdir, readFile, readlink, stat, symlink, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { after, before, describe, it } from "node:test";

import { buildProfileEnv, buildPlainEnv, buildZaiEnv, overridingAuthVars } from "../src/claude.js";
import { zaiConfig } from "../src/config.js";
import { buildSeed, mcpServersWithSecrets, SEED_ALLOWLIST, trustedProjects, writeSeed } from "../src/profiles/seed.js";
import {
  detachedShares,
  HISTORY_DIRS,
  HISTORY_FILES,
  HISTORY_ITEMS,
  linkShares,
  SHARED_DIRS,
  SHARED_FILES,
} from "../src/profiles/share.js";
import { tempHome } from "./helpers.js";

const byName = (a, b) => a.localeCompare(b);

describe("child environment", () => {
  it("gives a profile its config directory, canonicalised and unoverridable", () => {
    const env = buildProfileEnv({
      baseEnv: { PATH: "/bin", CLAUDE_CONFIG_DIR: "/somewhere/else" },
      configDir: "/tmp/profiles/work/home/",
      extra: { CLAUDE_CONFIG_DIR: "/hijack", FOO: "1" },
    });
    assert.equal(env.CLAUDE_CONFIG_DIR, "/tmp/profiles/work/home");
    assert.equal(env.FOO, "1");
    assert.equal(env.PATH, "/bin");
  });

  it("removes variables that would repoint the credential store", () => {
    const env = buildProfileEnv({
      baseEnv: { CLAUDE_SECURESTORAGE_CONFIG_DIR: "/x", ANTHROPIC_CONFIG_DIR: "/y", ANTHROPIC_PROFILE: "z" },
      configDir: "/tmp/p/home",
    });
    assert.equal(env.CLAUDE_SECURESTORAGE_CONFIG_DIR, undefined);
    assert.equal(env.ANTHROPIC_CONFIG_DIR, undefined);
    assert.equal(env.ANTHROPIC_PROFILE, undefined);
  });

  it("never sets a config directory for the default profile", () => {
    const env = buildPlainEnv({ baseEnv: { PATH: "/bin" }, extra: { FOO: "1" } });
    assert.equal(Object.hasOwn(env, "CLAUDE_CONFIG_DIR"), false);
  });

  it("adds a config directory to a Z.ai launch only when one is given", () => {
    const models = { primary: "glm-5.3", subagent: "glm-5.3-flash", fast: "glm-5.3-flash" };
    const base = { baseEnv: {}, apiKey: "k", config: zaiConfig({}), models };
    assert.equal(Object.hasOwn(buildZaiEnv(base), "CLAUDE_CONFIG_DIR"), false);
    assert.equal(buildZaiEnv({ ...base, configDir: "/tmp/z/home/" }).CLAUDE_CONFIG_DIR, "/tmp/z/home");
  });

  it("reports variables that would override a subscription login", () => {
    assert.deepEqual(overridingAuthVars({ ANTHROPIC_API_KEY: "sk", PATH: "/bin" }), ["ANTHROPIC_API_KEY"]);
    assert.deepEqual(overridingAuthVars({ CLAUDE_CODE_OAUTH_TOKEN: "t" }), ["CLAUDE_CODE_OAUTH_TOKEN"]);
    assert.deepEqual(overridingAuthVars({ ANTHROPIC_API_KEY: "  " }), []);
    assert.deepEqual(overridingAuthVars({}), []);
  });
});

describe("seeding a profile", () => {
  const source = {
    hasCompletedOnboarding: true,
    lastOnboardingVersion: "2.1.273",
    theme: "light",
    installMethod: "native",
    autoUpdates: true,
    oauthAccount: { emailAddress: "someone@company.com", organizationName: "Acme" },
    userID: "abc123",
    numStartups: 412,
    migrationVersion: 7,
    s1mAccessCache: { allowed: true },
    modelAccessCache: { opus: true },
    overageCreditGrantCache: { credits: 5 },
    githubRepoPaths: ["/work/secret-repo"],
    toolUsage: { Bash: 10 },
    mcpServers: { plain: { command: "x" }, withSecret: { command: "y", env: { API_KEY: "shh" } } },
    projects: {
      "/work/a": { hasTrustDialogAccepted: true, allowedTools: ["Bash(rm:*)"], mcpServers: { local: {} } },
      "/work/b": { hasTrustDialogAccepted: false },
    },
  };

  it("copies preferences and nothing else", () => {
    const seed = buildSeed(source);
    assert.deepEqual(
      Object.keys(seed).toSorted((a, b) => a.localeCompare(b)),
      ["autoUpdates", "hasCompletedOnboarding", "installMethod", "lastOnboardingVersion", "theme"],
    );
    for (const leak of [
      "oauthAccount",
      "userID",
      "numStartups",
      "migrationVersion",
      "s1mAccessCache",
      "modelAccessCache",
      "overageCreditGrantCache",
      "githubRepoPaths",
      "toolUsage",
      "mcpServers",
      "projects",
    ]) {
      assert.equal(Object.hasOwn(seed, leak), false, `${leak} must not be copied`);
    }
  });

  it("always marks onboarding complete, even when the source has not", () => {
    assert.equal(buildSeed({}).hasCompletedOnboarding, true);
    assert.equal(buildSeed({ hasCompletedOnboarding: false }).hasCompletedOnboarding, true);
  });

  it("copies MCP servers only when asked, and names the ones carrying secrets", () => {
    assert.equal(Object.hasOwn(buildSeed(source), "mcpServers"), false);
    const withMcp = buildSeed(source, { mcp: true });
    assert.deepEqual(Object.keys(withMcp.mcpServers), ["plain", "withSecret"]);
    assert.deepEqual(mcpServersWithSecrets(source.mcpServers), ["withSecret"]);
    assert.deepEqual(mcpServersWithSecrets(undefined), []);
  });

  it("copies trust only for already-trusted paths, and only that flag", () => {
    assert.deepEqual(trustedProjects(source), ["/work/a"]);
    const withTrust = buildSeed(source, { trust: true });
    assert.deepEqual(withTrust.projects, { "/work/a": { hasTrustDialogAccepted: true } });
    assert.equal(Object.hasOwn(buildSeed({ projects: {} }, { trust: true }), "projects"), false);
  });

  it("writes the seed 0600 as readable JSON", async () => {
    const home = await tempHome();
    try {
      const dir = join(home.dir, "home");
      const path = await writeSeed(dir, buildSeed(source));
      assert.equal((await stat(path)).mode & 0o777, 0o600);
      assert.equal(JSON.parse(await readFile(path, "utf8")).theme, "light");
    } finally {
      await home.cleanup();
    }
  });

  it("keeps the allowlist small and explicit", () => {
    assert.ok(SEED_ALLOWLIST.length <= 8, "a growing allowlist is how identity leaks in");
  });
});

describe("share linking", () => {
  let home;
  let defaultDir;
  let n = 0;
  before(async () => {
    home = await tempHome();
    defaultDir = join(home.dir, ".claude");
    await mkdir(defaultDir, { recursive: true });
  });
  after(() => home.cleanup());

  /** A fresh profile config directory, so each test starts from nothing. */
  const profileDir = async () => {
    n += 1;
    const dir = join(home.dir, "profiles", `p${n}`, "home");
    await mkdir(dir, { recursive: true });
    return dir;
  };
  const all = { config: true, history: true };

  it("shares plugins and ide, and every session-state directory a transcript refers to", () => {
    for (const dir of ["plugins", "ide"]) assert.ok(SHARED_DIRS.includes(dir), `${dir} is a shared directory`);
    assert.deepEqual(HISTORY_DIRS, [
      "projects",
      "file-history",
      "paste-cache",
      "plans",
      "tasks",
      "todos",
      "session-env",
    ]);
    assert.deepEqual(HISTORY_FILES, ["history.jsonl"]);
    assert.deepEqual(HISTORY_ITEMS, [...HISTORY_DIRS, "history.jsonl"]);
    assert.deepEqual(SHARED_FILES, ["CLAUDE.md"]);
    // Credentials and the account's own .claude.json are never in any list.
    for (const item of [...SHARED_DIRS, ...SHARED_FILES, ...HISTORY_ITEMS]) {
      assert.doesNotMatch(item, /credential|\.claude\.json|statsig|sessions/u);
    }
  });

  it("creates an absent shared directory in the source and links it, but never invents a file", async () => {
    const configDir = await profileDir();
    const result = await linkShares({ defaultDir, configDir, share: all });
    for (const item of [...SHARED_DIRS, ...HISTORY_DIRS]) {
      assert.ok(result.linked.includes(item), `${item} linked`);
      assert.equal((await stat(join(defaultDir, item))).isDirectory(), true, `${item} now exists in the source`);
      assert.equal(await readlink(join(configDir, item)), join(defaultDir, item));
    }
    assert.deepEqual(result.absent.toSorted(byName), ["CLAUDE.md", "history.jsonl"]);
    await assert.rejects(lstat(join(defaultDir, "CLAUDE.md")), /ENOENT/u);
    await assert.rejects(lstat(join(defaultDir, "history.jsonl")), /ENOENT/u);
    assert.deepEqual([result.occupied, result.adopted, result.kept], [[], [], []]);
  });

  it("links a file that exists and is idempotent on the second run", async () => {
    const configDir = await profileDir();
    await writeFile(join(defaultDir, "CLAUDE.md"), "shared memory\n");
    const first = await linkShares({ defaultDir, configDir, share: all });
    assert.ok(first.linked.includes("CLAUDE.md"));
    assert.equal(await readFile(join(configDir, "CLAUDE.md"), "utf8"), "shared memory\n");
    const second = await linkShares({ defaultDir, configDir, share: all });
    assert.deepEqual([second.occupied, second.adopted, second.kept], [[], [], []]);
    assert.ok(second.linked.includes("CLAUDE.md"));
  });

  it("links only history when config sharing is off, and nothing when both are off", async () => {
    const configDir = await profileDir();
    const result = await linkShares({ defaultDir, configDir, share: { config: false, history: true } });
    assert.deepEqual(result.linked, HISTORY_DIRS);
    assert.deepEqual(result.absent, ["history.jsonl"], "a history file nobody wrote is not invented");
    assert.deepEqual(await linkShares({ defaultDir, configDir, share: { config: false, history: false } }), {
      linked: [],
      absent: [],
      occupied: [],
      adopted: [],
      kept: [],
    });
  });

  it("refuses to clobber a real file standing where a directory should link", async () => {
    const configDir = await profileDir();
    await writeFile(join(configDir, "commands"), "a real file in the way\n");
    const result = await linkShares({ defaultDir, configDir, share: all });
    assert.deepEqual(result.occupied, ["commands"]);
    assert.equal(result.linked.includes("commands"), false);
    assert.equal(await readFile(join(configDir, "commands"), "utf8"), "a real file in the way\n");
    assert.deepEqual(await detachedShares({ configDir, share: all }), ["commands"]);
  });

  it("adopts a profile's own directory: entries move into the source, nested directories merge, identical files drop", async () => {
    const configDir = await profileDir();
    const own = join(configDir, "file-history");
    await mkdir(join(own, "s1"), { recursive: true });
    await mkdir(join(own, "s2"), { recursive: true });
    await mkdir(join(defaultDir, "file-history", "s1"), { recursive: true });
    await writeFile(join(own, "s1", "only-mine"), "mine\n");
    await writeFile(join(own, "s1", "same"), "same\n");
    await writeFile(join(own, "s2", "f"), "two\n");
    await writeFile(join(defaultDir, "file-history", "s1", "same"), "same\n");

    const result = await linkShares({ defaultDir, configDir, share: all });
    assert.ok(result.adopted.includes("file-history"));
    assert.deepEqual(result.kept, []);
    assert.equal((await lstat(own)).isSymbolicLink(), true);
    const shared = join(defaultDir, "file-history");
    assert.equal(await readFile(join(shared, "s1", "only-mine"), "utf8"), "mine\n");
    assert.equal(await readFile(join(shared, "s1", "same"), "utf8"), "same\n");
    assert.equal(await readFile(join(shared, "s2", "f"), "utf8"), "two\n");
    assert.deepEqual(await readdir(join(shared, "s1")), ["only-mine", "same"]);
    assert.deepEqual(
      await readdir(dirname(configDir)).then((names) => names.filter((n) => n.includes("unmerged"))),
      [],
    );
  });

  it("keeps a differing file aside rather than overwriting the shared one, and reports where", async () => {
    const configDir = await profileDir();
    const own = join(configDir, "plans");
    await mkdir(own, { recursive: true });
    await mkdir(join(defaultDir, "plans"), { recursive: true });
    await writeFile(join(own, "plan.md"), "profile version\n");
    await writeFile(join(own, "fresh.md"), "fresh\n");
    await writeFile(join(defaultDir, "plans", "plan.md"), "shared version\n");

    const result = await linkShares({ defaultDir, configDir, share: all });
    assert.equal(result.kept.length, 1);
    assert.match(result.kept[0], /plans\.unmerged-\d+$/u);
    assert.equal(await readFile(join(result.kept[0], "plan.md"), "utf8"), "profile version\n", "the loser is kept");
    assert.equal(await readFile(join(defaultDir, "plans", "plan.md"), "utf8"), "shared version\n");
    assert.equal(await readFile(join(defaultDir, "plans", "fresh.md"), "utf8"), "fresh\n", "the rest still moved");
    assert.equal(await readlink(own), join(defaultDir, "plans"));
    assert.ok(result.linked.includes("plans"));
    assert.equal(result.adopted.includes("plans"), false, "kept, not adopted");
  });

  it("appends a profile's own history.jsonl lines the source lacks, then links", async () => {
    const configDir = await profileDir();
    await writeFile(join(defaultDir, "history.jsonl"), '{"n":1}\n{"n":2}\n');
    await writeFile(join(configDir, "history.jsonl"), '{"n":2}\n{"n":3}');
    const result = await linkShares({ defaultDir, configDir, share: { config: false, history: true } });
    assert.ok(result.adopted.includes("history.jsonl"));
    assert.equal(await readFile(join(defaultDir, "history.jsonl"), "utf8"), '{"n":1}\n{"n":2}\n{"n":3}\n');
    assert.equal(await readlink(join(configDir, "history.jsonl")), join(defaultDir, "history.jsonl"));
  });

  it("replaces a link that points somewhere else", async () => {
    const configDir = await profileDir();
    await mkdir(join(home.dir, "elsewhere"), { recursive: true });
    await symlink(join(home.dir, "elsewhere"), join(configDir, "skills"));
    const result = await linkShares({ defaultDir, configDir, share: all });
    assert.ok(result.linked.includes("skills"));
    assert.equal(await readlink(join(configDir, "skills")), join(defaultDir, "skills"));
  });

  it("spots a share that an atomic write turned back into a real file", async () => {
    const configDir = await profileDir();
    await symlink(join(defaultDir, "skills"), join(configDir, "skills"));
    await writeFile(join(configDir, "CLAUDE.md"), "no longer shared\n");
    const detached = await detachedShares({ configDir, share: { config: true, history: false } });
    assert.deepEqual(detached, ["CLAUDE.md"]);
    assert.deepEqual(await detachedShares({ configDir, share: { config: false, history: false } }), []);
  });
});
