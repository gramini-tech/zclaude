// Creating, preparing and deleting a profile. The point of these tests is the
// boundary: everything a profile does happens inside its own directory, and the
// default Claude Code installation comes out byte for byte identical.

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { lstat, mkdir, readdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { describe, it } from "node:test";

import { describeShare, parseShare } from "../src/profile-commands.js";
import { createProfile, defaultConfigDir, deleteProfile, prepareLaunch } from "../src/profiles/launch.js";
import { getRegistered } from "../src/profiles/registry.js";
import { HISTORY_DIRS, SHARED_DIRS } from "../src/profiles/share.js";
import { tempHome } from "./helpers.js";

const byName = (a, b) => a.localeCompare(b);

/** Every file under a directory, with a hash, so a test can prove nothing moved. */
async function snapshot(dir) {
  const entries = await readdir(dir, { recursive: true, withFileTypes: true }).catch(() => []);
  const out = {};
  for (const entry of entries) {
    if (!entry.isFile()) continue;
    const path = join(entry.parentPath ?? entry.path, entry.name);
    out[path.slice(dir.length + 1)] = createHash("sha256")
      .update(await readFile(path))
      .digest("hex");
  }
  return out;
}

async function setup() {
  const home = await tempHome();
  const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude") };
  const claudeDir = join(home.dir, ".claude");
  await mkdir(join(claudeDir, "agents"), { recursive: true });
  await mkdir(join(claudeDir, "projects", "repo"), { recursive: true });
  await writeFile(join(claudeDir, "agents", "reviewer.md"), "agent\n");
  await writeFile(join(claudeDir, "history.jsonl"), '{"display":"hi"}\n');
  await writeFile(join(claudeDir, "settings.json"), JSON.stringify({ env: { ANTHROPIC_MODEL: "opus" }, theme: "x" }));
  await writeFile(
    join(claudeDir, ".claude.json"),
    JSON.stringify({
      theme: "dark",
      oauthAccount: { emailAddress: "me@x.y" },
      mcpServers: { linear: { command: "npx", env: { LINEAR_KEY: "secret" } } },
      projects: { "/work/repo": { hasTrustDialogAccepted: true, allowedTools: ["Bash"] } },
    }),
  );
  return { home, env, claudeDir };
}

describe("profile lifecycle", () => {
  it("creates a profile inside its own root and leaves the default installation untouched", async () => {
    const { home, env, claudeDir } = await setup();
    try {
      const before = await snapshot(claudeDir);
      const dirsBefore = new Set(await readdir(claudeDir));
      const { record } = await createProfile({ name: "work", provider: "anthropic", env, platform: "linux" });
      assert.equal(record.dir, join(env.ZCLAUDE_HOME, "profiles", "work", "home"));
      // The contract: no file of the default installation is written (so never
      // .claude.json, settings.json or a credential), and the only thing added
      // is the empty shared directories the profile now links to.
      assert.deepEqual(await snapshot(claudeDir), before, "creating a profile writes no file into ~/.claude");
      const added = (await readdir(claudeDir)).filter((name) => !dirsBefore.has(name)).toSorted(byName);
      assert.deepEqual(
        added,
        [...SHARED_DIRS, ...HISTORY_DIRS].filter((name) => !dirsBefore.has(name)).toSorted(byName),
      );
      for (const name of added) assert.equal((await stat(join(claudeDir, name))).isDirectory(), true);

      const seeded = JSON.parse(await readFile(join(record.dir, ".claude.json"), "utf8"));
      assert.equal(seeded.theme, "dark");
      assert.equal(seeded.oauthAccount, undefined);
      assert.equal(seeded.mcpServers, undefined, "MCP servers carry secrets and are opt-in");
      assert.equal(seeded.projects, undefined, "tool permissions are never inherited");
      assert.equal((await stat(join(record.dir, ".claude.json"))).mode & 0o777, 0o600);

      assert.equal(await readFile(join(record.dir, "agents", "reviewer.md"), "utf8"), "agent\n");
      assert.equal(await readFile(join(record.dir, "history.jsonl"), "utf8"), '{"display":"hi"}\n');
    } finally {
      await home.cleanup();
    }
  });

  it("copies MCP servers and trust only when asked", async () => {
    const { home, env } = await setup();
    try {
      const { record } = await createProfile({
        name: "full",
        provider: "anthropic",
        mcp: true,
        trust: true,
        env,
        platform: "linux",
      });
      const seeded = JSON.parse(await readFile(join(record.dir, ".claude.json"), "utf8"));
      assert.equal(seeded.mcpServers.linear.env.LINEAR_KEY, "secret");
      assert.deepEqual(seeded.projects, { "/work/repo": { hasTrustDialogAccepted: true } });
      assert.equal(seeded.projects["/work/repo"].allowedTools, undefined);
    } finally {
      await home.cleanup();
    }
  });

  it("gives a Z.ai profile the shared settings without its model keys, and passes no --settings", async () => {
    const { home, env } = await setup();
    try {
      const { record } = await createProfile({ name: "glm", provider: "zai", env, platform: "linux" });
      const prepared = await prepareLaunch(record, env);
      assert.deepEqual(prepared.claudeArgs, [], "nothing to inject means nothing on the command line");
      const shared = JSON.parse(await readFile(join(record.dir, "settings.json"), "utf8"));
      assert.equal(shared.theme, "x");
      assert.equal(shared.env, undefined, "ANTHROPIC_MODEL would override the GLM models zclaude selects");
      assert.equal((await lstat(join(record.dir, "settings.json"))).isSymbolicLink(), false);
      const base = await readFile(join(dirname(record.dir), "settings.base.json"), "utf8");
      assert.deepEqual(JSON.parse(base), shared);
      assert.deepEqual(prepared.detached, []);
      assert.deepEqual([prepared.folded, prepared.preserved, prepared.settingsError], [[], null, null]);
      assert.equal("removedSettings" in prepared, false);
    } finally {
      await home.cleanup();
    }
  });

  it("passes --settings only for the router's injected values, in a content-named file", async () => {
    const { home, env } = await setup();
    try {
      const { record } = await createProfile({ name: "work", provider: "anthropic", env, platform: "linux" });
      const inject = { ANTHROPIC_BASE_URL: "http://127.0.0.1:1", ANTHROPIC_AUTH_TOKEN: "zcr_t" };
      const prepared = await prepareLaunch(record, env, { inject });
      assert.equal(prepared.claudeArgs[0], "--settings");
      assert.match(prepared.claudeArgs[1], /session-settings-[\da-f]{12}\.json$/u);
      assert.deepEqual(JSON.parse(await readFile(prepared.claudeArgs[1], "utf8")), { env: inject });
      const profileSettings = JSON.parse(await readFile(join(record.dir, "settings.json"), "utf8"));
      assert.deepEqual(
        profileSettings.env,
        { ANTHROPIC_MODEL: "opus" },
        "the injected values never enter the managed copy",
      );
      assert.deepEqual((await prepareLaunch(record, env, { inject: {} })).claudeArgs, []);
    } finally {
      await home.cleanup();
    }
  });

  it("an Anthropic profile keeps the model preferences, and a launch folds an in-profile edit back", async () => {
    const { home, env, claudeDir } = await setup();
    try {
      const { record } = await createProfile({ name: "work", provider: "anthropic", env, platform: "linux" });
      await prepareLaunch(record, env);
      const own = join(record.dir, "settings.json");
      assert.equal(JSON.parse(await readFile(own, "utf8")).env.ANTHROPIC_MODEL, "opus");

      // What Claude Code does for /model: it rewrites the file in the profile.
      const edited = JSON.parse(await readFile(own, "utf8"));
      edited.theme = "dark";
      edited.env.EXTRA = "1";
      edited.env.ANTHROPIC_API_KEY = "sk-never";
      await writeFile(own, JSON.stringify(edited));

      const prepared = await prepareLaunch(record, env);
      assert.deepEqual(prepared.folded.toSorted(byName), ["env.EXTRA", "theme"]);
      const source = JSON.parse(await readFile(join(claudeDir, "settings.json"), "utf8"));
      assert.equal(source.theme, "dark");
      assert.equal(source.env.EXTRA, "1");
      assert.equal(source.env.ANTHROPIC_API_KEY, undefined, "an auth key is never folded back");
      assert.equal(JSON.parse(await readFile(own, "utf8")).env.ANTHROPIC_API_KEY, undefined);
    } finally {
      await home.cleanup();
    }
  });

  it("reports unusable default settings and keeps the profile's copy", async () => {
    const { home, env, claudeDir } = await setup();
    try {
      const { record } = await createProfile({ name: "work", provider: "anthropic", env, platform: "linux" });
      await prepareLaunch(record, env);
      const own = join(record.dir, "settings.json");
      const before = await readFile(own, "utf8");
      await writeFile(join(claudeDir, "settings.json"), "{half written");
      const prepared = await prepareLaunch(record, env);
      assert.match(prepared.settingsError, /not valid JSON/u);
      assert.equal(await readFile(own, "utf8"), before);
      assert.equal(await readFile(join(claudeDir, "settings.json"), "utf8"), "{half written");
    } finally {
      await home.cleanup();
    }
  });

  it("adopts a directory a profile grew before it was shared, and reports it", async () => {
    const { home, env, claudeDir } = await setup();
    try {
      const { record } = await createProfile({
        name: "old",
        provider: "anthropic",
        share: { config: false, history: false },
        env,
        platform: "linux",
      });
      await mkdir(join(record.dir, "file-history", "s1"), { recursive: true });
      await writeFile(join(record.dir, "file-history", "s1", "f"), "kept\n");
      const shared = { ...record, share: { config: true, history: true } };
      const prepared = await prepareLaunch(shared, env);
      assert.ok(prepared.adopted.includes("file-history"));
      assert.deepEqual(prepared.kept, []);
      assert.equal(await readFile(join(claudeDir, "file-history", "s1", "f"), "utf8"), "kept\n");
      assert.equal((await lstat(join(record.dir, "file-history"))).isSymbolicLink(), true);
    } finally {
      await home.cleanup();
    }
  });

  it("shares nothing when asked for nothing", async () => {
    const { home, env } = await setup();
    try {
      const { record } = await createProfile({
        name: "clean",
        provider: "anthropic",
        share: { config: false, history: false },
        env,
        platform: "linux",
      });
      const prepared = await prepareLaunch(record, env);
      assert.deepEqual(prepared.claudeArgs, []);
      assert.deepEqual(await readdir(record.dir), [".claude.json"]);
    } finally {
      await home.cleanup();
    }
  });

  it("merges a profile-local history.jsonl into the shared one instead of leaving it detached", async () => {
    const { home, env, claudeDir } = await setup();
    try {
      const { record } = await createProfile({ name: "work", provider: "anthropic", env, platform: "linux" });
      await rm(join(record.dir, "history.jsonl"));
      await writeFile(join(record.dir, "history.jsonl"), '{"display":"local"}\n');
      const prepared = await prepareLaunch(record, env);
      assert.deepEqual(prepared.detached, []);
      assert.ok(prepared.adopted.includes("history.jsonl"));
      assert.equal(
        await readFile(join(claudeDir, "history.jsonl"), "utf8"),
        '{"display":"hi"}\n{"display":"local"}\n',
        "the local line is appended, nothing is lost",
      );
    } finally {
      await home.cleanup();
    }
  });

  it("reports a share a real file is blocking, and never replaces that file", async () => {
    const { home, env } = await setup();
    try {
      const { record } = await createProfile({ name: "work", provider: "anthropic", env, platform: "linux" });
      await rm(join(record.dir, "skills"));
      await writeFile(join(record.dir, "skills"), "local\n");
      const prepared = await prepareLaunch(record, env);
      assert.deepEqual(prepared.detached, ["skills"]);
      assert.ok(prepared.occupied.includes("skills"));
      assert.equal(await readFile(join(record.dir, "skills"), "utf8"), "local\n");
    } finally {
      await home.cleanup();
    }
  });

  it("says so when a launch has to recreate a directory that vanished", async () => {
    const { home, env } = await setup();
    try {
      const { record } = await createProfile({ name: "work", provider: "anthropic", env, platform: "linux" });
      assert.equal((await prepareLaunch(record, env)).recreated, false);
      await rm(record.dir, { recursive: true, force: true });
      const prepared = await prepareLaunch(record, env);
      assert.equal(prepared.recreated, true);
      assert.equal((await stat(prepared.configDir)).isDirectory(), true, "the launch still works");
    } finally {
      await home.cleanup();
    }
  });

  it("deleting a profile removes its directory and registry entry, never what it pointed at", async () => {
    const { home, env, claudeDir } = await setup();
    try {
      const { record } = await createProfile({ name: "work", provider: "anthropic", env, platform: "linux" });
      const before = await snapshot(claudeDir);
      await deleteProfile(record, env);
      assert.equal(await getRegistered("work", env), null);
      await assert.rejects(stat(record.dir));
      assert.deepEqual(await snapshot(claudeDir), before, "the shared originals survive");
    } finally {
      await home.cleanup();
    }
  });

  it("refuses a name that would escape the profiles directory", async () => {
    const { home, env } = await setup();
    try {
      await assert.rejects(
        createProfile({ name: "../escape", provider: "anthropic", env, platform: "linux" }),
        /not a valid profile name|reserved/u,
      );
      await assert.rejects(createProfile({ name: "auto", provider: "zai", env, platform: "linux" }), /reserved/u);
    } finally {
      await home.cleanup();
    }
  });

  it("follows CLAUDE_CONFIG_DIR when deciding what to seed from", async () => {
    const { home, env } = await setup();
    try {
      assert.equal(defaultConfigDir(env), join(home.dir, ".claude"));
      assert.equal(defaultConfigDir({ ...env, CLAUDE_CONFIG_DIR: "/custom/dir/" }), "/custom/dir");
      // A shell pinned to a profile names that profile, never what profiles borrow from.
      const inside = join(env.ZCLAUDE_HOME, "profiles", "work", "home");
      assert.equal(defaultConfigDir({ ...env, CLAUDE_CONFIG_DIR: inside }), join(home.dir, ".claude"));
    } finally {
      await home.cleanup();
    }
  });
});

describe("sharing options", () => {
  it("accepts the four documented answers and nothing else", () => {
    assert.deepEqual(parseShare("all"), { config: true, history: true });
    assert.deepEqual(parseShare("Config"), { config: true, history: false });
    assert.deepEqual(parseShare(" history "), { config: false, history: true });
    assert.deepEqual(parseShare("none"), { config: false, history: false });
    assert.equal(parseShare(undefined), null, "no flag means ask, not a default");
    assert.throws(() => parseShare("some"), /does not accept/u);
  });

  it("describes what a profile shares in words a list can print", () => {
    assert.equal(describeShare({ config: true, history: true }), "config + history");
    assert.equal(describeShare({ config: false, history: false }), "nothing");
    assert.equal(describeShare(undefined), "nothing");
  });
});
