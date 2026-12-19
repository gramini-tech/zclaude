/* eslint-disable unicorn/max-nested-calls, unicorn/no-top-level-assignment-in-function -- test idioms: hooks assign per-test state, fakes record calls in one line, and a timer or a global is patched by assignment */
// What sync reads from and writes to a machine: the keys of the synced state
// and the local state each one stands for, in a temporary ZCLAUDE_HOME whose
// secrets go to the file store.

import assert from "node:assert/strict";
import { realpathSync } from "node:fs";
import { mkdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";

import { readAccounts, setActive, setPin } from "../src/active.js";
import { createProfile } from "../src/profiles/launch.js";
import { profileConfigDir } from "../src/profiles/paths.js";
import { getRegistered, listRegistered, putRegistered } from "../src/profiles/registry.js";
import { DEFAULT_ROUTER_CONFIG, loadRouterConfig, routerConfigPath, writeRouterConfig } from "../src/router/config.js";
import { loadCredential, saveCredential } from "../src/store.js";
import { readSecret, writeSecret } from "../src/sync/secrets.js";
import { apply, hostTag, localFolder, portableFolder, routerTableWritten, snapshot } from "../src/sync/state.js";
import { isSyncedLogin } from "../src/sync/tokens.js";
import { isolatedEnv, tempHome } from "./helpers.js";

/** No Keychain anywhere in this file: the file store, as on Linux. */
const LINUX = "linux";
const TOKEN = "sk-ant-oat01-synctoken0000000000000000";
const TOKEN_RECORD = { token: TOKEN, createdAt: "2026-12-19T00:00:00.000Z", expiresAt: "2027-12-19T00:00:00.000Z" };
const VLLM = {
  name: "gpu",
  provider: "vllm",
  url: "http://127.0.0.1:8003",
  network: "lan",
  model: { id: "qwen3.6-35b-a3b", contextWindow: 131_072, tools: true },
  equivalent: "sonnet",
  label: "GPU box",
};
/** What the registry keeps of VLLM that travels. */
const VLLM_VALUE = {
  provider: "vllm",
  share: { config: false, history: false },
  label: "GPU box",
  url: "http://127.0.0.1:8003",
  network: "lan",
  model: { id: "qwen3.6-35b-a3b", contextWindow: 131_072, tools: true },
  equivalent: "sonnet",
  account: null,
};

let home;
let realHome;
let env;
let options;
/** Every test starts from a home with nothing in it, so one profile's name is reused freely. */
let fresh;

before(async () => {
  home = await tempHome();
  // A pin is stored through its real path (macOS's /var is /private/var), so home is too.
  realHome = realpathSync(home.dir);
  env = isolatedEnv(home.dir);
  options = { env, platform: LINUX, home: realHome };
  fresh = async () => rm(env.ZCLAUDE_HOME, { recursive: true, force: true });
});
after(async () => home.cleanup());

const keys = async () => [...(await snapshot(options)).keys()].toSorted((a, b) => a.localeCompare(b, "en"));

describe("snapshot", () => {
  it("carries a profile's portable fields and never this machine's directory", async () => {
    await fresh();
    await putRegistered(VLLM, env);
    const state = await snapshot(options);
    assert.deepEqual(state.get("profile/gpu"), VLLM_VALUE);
    assert.notEqual((await getRegistered("gpu", env)).createdAt, undefined, "the record has fields sync leaves out");
    assert.deepEqual(await keys(), ["profile/gpu"]);
  });

  it("carries a Z.ai profile with its key, a Claude profile without a login, and no secret where there is none", async () => {
    await fresh();
    await putRegistered({ name: "glm", provider: "zai", dir: profileConfigDir("glm", env) }, env);
    await createProfile({ name: "work", provider: "anthropic", env, platform: LINUX });
    assert.deepEqual(await keys(), ["profile/glm", "profile/work"], "no key yet, no login: nothing to carry");
    await saveCredential(
      { apiKey: "zai-key-1", email: "me@example.com", source: "oauth" },
      { env, platform: LINUX, profile: "glm" },
    );
    const state = await snapshot(options);
    assert.deepEqual(state.get("secret/glm"), { kind: "zai", apiKey: "zai-key-1", email: "me@example.com" });
    const work = state.get("profile/work");
    assert.equal(work.provider, "anthropic");
    assert.deepEqual(work.share, { config: true, history: true });
    assert.equal(work.account, null);
    assert.equal(Object.hasOwn(work, "dir"), false);
    assert.equal(Object.hasOwn(work, "credentialService"), false);
    assert.equal((await getRegistered("work", env)).dir.startsWith(env.ZCLAUDE_HOME), true);
  });

  it("carries a Claude profile's synced token, as stored", async () => {
    await fresh();
    await createProfile({ name: "work", provider: "anthropic", env, platform: LINUX });
    assert.equal((await snapshot(options)).has("secret/work"), false);
    await writeSecret("token:work", JSON.stringify(TOKEN_RECORD), { env, platform: LINUX });
    assert.deepEqual((await snapshot(options)).get("secret/work"), { kind: "claude-token", ...TOKEN_RECORD });
  });

  it("carries the route table as written, the active account when it is not the default, and folder pins", async () => {
    await fresh();
    assert.equal((await snapshot(options)).has("router"), false, "a machine that never touched routing has no say");
    assert.equal((await snapshot(options)).has("active"), false);
    await writeRouterConfig({ ...DEFAULT_ROUTER_CONFIG, enabled: true }, { env });
    await setActive("gpu", env);
    const project = join(home.dir, "work", "proj");
    await mkdir(project, { recursive: true });
    await setPin(project, "glm", env);
    const state = await snapshot(options);
    assert.deepEqual(state.get("router"), JSON.parse(await readFile(routerConfigPath(env), "utf8")));
    assert.equal(state.get("router").enabled, true);
    assert.equal(state.get("active"), "gpu");
    assert.equal(state.get("pin/~/work/proj"), "glm", "a pin under the home travels from the home");
    assert.deepEqual(await keys(), ["active", "pin/~/work/proj", "router"]);
  });
});

describe("portableFolder and localFolder", () => {
  it("write a folder under the home directory from there, and others as they are", () => {
    const base = join(realHome, "work", "proj");
    assert.equal(portableFolder(base, realHome), "~/work/proj");
    assert.equal(localFolder("~/work/proj", realHome), base);
    assert.equal(localFolder(portableFolder(base, realHome), realHome), base);
    const elsewhere = join(realHome, "..", "elsewhere", "repo");
    assert.equal(portableFolder(elsewhere, home.dir), elsewhere, "outside the home: the absolute path");
    assert.equal(localFolder(elsewhere, home.dir), elsewhere);
    assert.equal(portableFolder(realHome, realHome), realHome, "the home directory itself stays absolute");
    assert.equal(portableFolder(join(realHome, "..", "elsewhere"), realHome), join(realHome, "..", "elsewhere"));
  });
});

describe("apply", () => {
  it("adds a model server from the vault, updates it, and removes it", async () => {
    await fresh();
    assert.equal(await apply("profile/gpu", VLLM_VALUE, options), "gpu added");
    const added = await getRegistered("gpu", env);
    assert.equal(added.url, "http://127.0.0.1:8003");
    assert.equal(added.model.tools, true);
    assert.equal(added.dir, null, "a model server has no directory");
    const changed = { ...VLLM_VALUE, label: "GPU box 2", url: "https://ml.lan:8000" };
    assert.equal(await apply("profile/gpu", changed, options), "gpu updated");
    assert.equal((await getRegistered("gpu", env)).label, "GPU box 2");
    assert.equal((await getRegistered("gpu", env)).url, "https://ml.lan:8000");
    assert.equal(await apply("profile/gpu", null, options), "gpu removed");
    assert.equal(await getRegistered("gpu", env), null);
    assert.equal(await apply("profile/gpu", null, options), "gpu already gone");
  });

  it("makes a Claude profile here, with its directory, its share and its label", async () => {
    await fresh();
    const value = { provider: "anthropic", share: { config: false, history: true }, label: "Work", account: null };
    assert.equal(await apply("profile/work", value, options), "work added");
    const record = await getRegistered("work", env);
    assert.equal(record.provider, "anthropic");
    assert.deepEqual(record.share, { config: false, history: true });
    assert.equal(record.label, "Work");
    assert.equal(record.dir.startsWith(env.ZCLAUDE_HOME), true);
    assert.equal((await stat(record.dir)).isDirectory(), true);
    assert.deepEqual((await snapshot(options)).get("profile/work"), value, "what was applied is what is read back");
    assert.equal(await apply("profile/work", null, options), "work removed");
    assert.equal(await getRegistered("work", env), null);
  });

  it("updates a Claude profile's label and account, and leaves its provider and directory as they are", async () => {
    await fresh();
    await createProfile({ name: "work", provider: "anthropic", env, platform: LINUX });
    const { dir } = await getRegistered("work", env);
    const value = { provider: "zai", label: "Renamed", account: { accountUuid: "a", organizationUuid: "o" } };
    assert.equal(await apply("profile/work", value, options), "work updated");
    const record = await getRegistered("work", env);
    assert.equal(record.provider, "anthropic");
    assert.equal(record.dir, dir);
    assert.equal(record.label, "Renamed");
    assert.equal(record.account.accountUuid, "a");
  });

  it("sets the active account new sessions start on, and the default again for a deletion", async () => {
    await fresh();
    assert.equal(await apply("active", "gpu", options), "new sessions start on gpu");
    assert.equal((await readAccounts(env)).active, "gpu");
    assert.equal(JSON.parse(await readFile(join(env.ZCLAUDE_HOME, "accounts.json"), "utf8")).active, "gpu");
    assert.equal(await apply("active", null, options), "new sessions start on claude");
    assert.equal((await readAccounts(env)).active, "claude");
  });

  it("pins a folder that is on this machine, and only waits for one that is not", async () => {
    await fresh();
    assert.equal(
      await apply("pin/~/nowhere", "gpu", options),
      "~/nowhere is not on this machine; its pin waits for it",
    );
    assert.deepEqual((await readAccounts(env)).pins, {});
    const project = join(home.dir, "work", "proj");
    await mkdir(project, { recursive: true });
    assert.equal(await apply("pin/~/work/proj", "gpu", options), "~/work/proj pinned to gpu");
    assert.equal((await readAccounts(env)).pins[realpathSync(project)], "gpu", "stored through its real path");
    assert.equal(await apply("pin/~/work/proj", null, options), "~/work/proj unpinned");
    assert.deepEqual((await readAccounts(env)).pins, {});
  });

  it("writes the route table from the vault, and leaves it alone for a deletion", async () => {
    await fresh();
    assert.equal(await routerTableWritten(env), false);
    assert.equal(await apply("router", { ...DEFAULT_ROUTER_CONFIG, enabled: true }, options), "router table updated");
    assert.equal(await routerTableWritten(env), true);
    assert.equal((await loadRouterConfig({ env })).config.enabled, true);
    assert.equal(await apply("router", null, options), "router table left alone");
    assert.equal((await loadRouterConfig({ env })).config.enabled, true, "a machine keeps the table it has");
  });

  it("stores a Z.ai key where a launch reads it, and removes it", async () => {
    await fresh();
    await putRegistered({ name: "glm", provider: "zai", dir: profileConfigDir("glm", env) }, env);
    assert.equal(
      await apply("secret/glm", { kind: "zai", apiKey: "zai-key-1", email: "me@example.com" }, options),
      "glm's Z.ai key stored",
    );
    const stored = await loadCredential({ env, platform: LINUX, profile: "glm" });
    assert.equal(stored.apiKey, "zai-key-1");
    assert.equal(stored.email, "me@example.com");
    assert.equal(
      JSON.parse(await readFile(join(profileConfigDir("glm", env), "..", "zai-credentials.json"), "utf8")).apiKey,
      "zai-key-1",
      "the file store, as on a machine with no Keychain",
    );
    assert.equal(
      JSON.parse(await readFile(join(profileConfigDir("glm", env), "..", "zai-profile.json"), "utf8")).source,
      "sync",
    );
    assert.equal(await apply("secret/glm", null, options), "glm's synced credential removed");
    assert.equal(await loadCredential({ env, platform: LINUX, profile: "glm" }).catch(() => null), null);
    assert.equal(
      await apply("secret/glm", { kind: "passkey" }, options),
      "glm: a credential kind this zclaude does not know",
    );
  });

  it("stores a Claude profile's token and installs it as the profile's login here", async () => {
    await fresh();
    await createProfile({ name: "work", provider: "anthropic", env, platform: LINUX });
    const record = await getRegistered("work", env);
    assert.equal(
      await apply("secret/work", { kind: "claude-token", ...TOKEN_RECORD }, options),
      "work signed in here with its synced one-year token",
    );
    assert.equal(JSON.parse(await readSecret("token:work", options)).token, TOKEN);
    const login = JSON.parse(await readFile(join(record.dir, ".credentials.json"), "utf8"));
    assert.equal(login.claudeAiOauth.accessToken, TOKEN);
    assert.equal(isSyncedLogin(login), true);
    assert.equal(await apply("secret/work", null, options), "work's synced credential removed");
    assert.equal(await readSecret("token:work", options), null);
  });

  it("keeps a real login when a Claude profile's token arrives, and says so", async () => {
    await fresh();
    await createProfile({ name: "work", provider: "anthropic", env, platform: LINUX });
    const record = await getRegistered("work", env);
    const real = `${JSON.stringify({ claudeAiOauth: { accessToken: "real", refreshToken: "rt", expiresAt: 1 } })}\n`;
    await writeFile(join(record.dir, ".credentials.json"), real);
    assert.equal(
      await apply("secret/work", { kind: "claude-token", ...TOKEN_RECORD }, options),
      "work's Claude token stored (this machine keeps its own login for it)",
    );
    assert.equal(await readFile(join(record.dir, ".credentials.json"), "utf8"), real);
  });

  it("says so for a key this zclaude does not know, and changes nothing", async () => {
    await fresh();
    assert.equal(
      await apply("mood/happy", { smile: true }, options),
      "mood/happy is not something this zclaude syncs; update zclaude",
    );
    assert.deepEqual(await listRegistered(env), []);
  });
});

describe("hostTag", () => {
  it("shortens a machine's name to what a profile moved aside is called", () => {
    assert.equal(hostTag("MacBook-Pro.local"), "macbook-pro");
    assert.equal(hostTag("Vipin's Air"), "vipin-s-air");
    assert.equal(hostTag(""), "here");
    assert.equal(hostTag(null), "here");
  });
});
