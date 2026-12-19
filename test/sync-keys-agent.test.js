// The keys agent (sync/keys-agent.js): zclaude's Keychain items for a process
// the Keychain will not answer, such as one in an SSH session. The agent runs
// in-process here over a real Unix socket in a temporary home; the Keychain is
// a fake `security` runner or an in-memory store, and no launchd is asked.

import assert from "node:assert/strict";
import { stat } from "node:fs/promises";
import { after, describe, it } from "node:test";

import { AGENT_FLAG, isOwnItem, readCredential, shutOut, writeCredential } from "../src/credentials/keychain.js";
import { askKeys, serveKeys, socketPath } from "../src/sync/keys-agent.js";
import { readSecret, writeSecret } from "../src/sync/secrets.js";
import { tempHome } from "./helpers.js";

/** A Keychain in memory, as the agent's store: items by service. */
function memoryStore() {
  const items = new Map();
  return {
    items,
    read: async ({ service }) => items.get(service) ?? null,
    write: async ({ service, value }) => {
      items.set(service, value);
    },
    remove: async ({ service }) => items.delete(service),
  };
}

/** One temporary home for this file; each test's agent takes its socket away when it goes idle. */
const home = await tempHome();
const env = { HOME: home.dir, ZCLAUDE_HOME: `${home.dir}/.zclaude`, PATH: "", USER: "tester" };
/** The same machine seen from an SSH session, which is where the agent is asked. */
const ssh = { ...env, SSH_CONNECTION: "10.0.0.2 52000 10.0.0.1 22" };
after(() => home.cleanup());

describe("the keys agent", () => {
  it("serves zclaude's items over a socket only this user can open, and gives way when idle", async () => {
    const store = memoryStore();
    const serving = serveKeys({ env, store, idleMs: 500 });
    const ask = (request) => askKeys(request, { env, start: async () => {} });
    await ask({ op: "write", service: "zclaude-sync-vault", value: "the-key" });
    assert.equal((await stat(socketPath(env))).mode & 0o777, 0o600);
    assert.equal(await ask({ op: "read", service: "zclaude-sync-vault" }), "the-key");
    assert.equal(await ask({ op: "remove", service: "zclaude-sync-vault" }), true);
    assert.equal(await ask({ op: "read", service: "zclaude-sync-vault" }), null);
    await serving;
    await assert.rejects(stat(socketPath(env)), "an idle agent takes its socket away");
  });

  it("serves only zclaude's items: never the default login's, never another app's", async () => {
    for (const ok of [
      "zclaude",
      "zclaude-sync-google",
      "zclaude-claude-token-work",
      "Claude Code-credentials-0a1b2c3d",
    ])
      assert.ok(isOwnItem(ok), ok);
    for (const no of ["Claude Code-credentials", "Chrome Safe Storage", "zclaudeX", "Claude Code-credentials-xyz"])
      assert.equal(isOwnItem(no), false, no);
    const serving = serveKeys({ env, store: memoryStore(), idleMs: 300 });
    await assert.rejects(
      askKeys({ op: "read", service: "Claude Code-credentials" }, { env, start: async () => {} }),
      /not a zclaude item/u,
    );
    await serving;
  });

  it("is started when nothing answers, and asked again until it does", async () => {
    const store = memoryStore();
    store.items.set("zclaude-sync-google", "g");
    let launched = 0;
    let serving = null;
    const start = async () => {
      launched += 1;
      // Idle longer than the client's retry pause, as the real one (a minute) is.
      serving = serveKeys({ env, store, idleMs: 1000 });
    };
    assert.equal(await askKeys({ op: "read", service: "zclaude-sync-google" }, { env, start }), "g");
    assert.equal(launched, 1);
    await serving;
  });

  it("gives up with the reason when it never comes up", async () => {
    await assert.rejects(
      askKeys({ op: "read", service: "zclaude" }, { env, start: async () => {}, sleep: async () => {}, waitMs: 500 }),
      /the keys agent did not answer \(ENOENT\)/u,
    );
  });

  it("never asks itself", async () => {
    await assert.rejects(
      askKeys({ op: "read", service: "zclaude" }, { env: { ...env, [AGENT_FLAG]: "1" } }),
      /cannot reach/u,
    );
  });
});

describe("a Keychain call the session is shut out of", () => {
  /** The Keychain as an SSH session meets it: a read answers 36 with no words, a write says why. */
  const sshKeychain = async (args) =>
    args[0] === "find-generic-password"
      ? { code: 36, stdout: "", stderr: "" }
      : {
          code: 0,
          stdout: "",
          stderr: "security: SecKeychainItemCreateFromContent (<default>): User interaction is not allowed.",
        };

  it("recognises macOS's refusal, in words or as status 36, and nothing else", () => {
    assert.equal(shutOut({ code: 36, stderr: "" }), true);
    assert.equal(shutOut({ code: 0, stderr: "add-generic-password: returned -25308" }), true);
    assert.equal(shutOut({ code: 44, stderr: "The specified item could not be found in the keychain." }), false);
    assert.equal(shutOut({ code: 1, stderr: "refused" }), false);
  });

  it("outside SSH, or for an item that is not zclaude's, says the refusal as it is and asks no agent", async () => {
    const refusing = async () => ({ code: 36, stdout: "", stderr: "User interaction is not allowed." });
    await assert.rejects(readCredential({ service: "zclaude", env, security: refusing }), /User interaction/u);
    await assert.rejects(
      readCredential({ service: "Claude Code-credentials", env: ssh, security: refusing }),
      /User interaction/u,
    );
  });

  it("goes to the agent in the desktop session for any zclaude item: sync's secrets and a Z.ai key alike", async () => {
    const store = memoryStore();
    store.items.set("zclaude-sync-vault", "vault-key");
    const serving = serveKeys({ env, store, idleMs: 400 });
    const mac = { env: ssh, platform: "darwin", security: sshKeychain };
    assert.equal(await readSecret("vault", mac), "vault-key");
    await writeSecret("google", "token", mac);
    assert.equal(store.items.get("zclaude-sync-google"), "token", "a write lands in the desktop session's Keychain");
    // The Z.ai key store's item, which `sync on` over SSH failed to write on the mini.
    await writeCredential({
      service: "zclaude",
      account: "zai:chinese",
      secret: "key",
      env: ssh,
      security: sshKeychain,
    });
    assert.equal(store.items.get("zclaude"), "key");
    assert.equal(
      await readCredential({ service: "zclaude", account: "zai:chinese", env: ssh, security: sshKeychain }),
      "key",
    );
    await serving;
  });
});
