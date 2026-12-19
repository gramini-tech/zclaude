// The keys agent (sync/keys-agent.js): sync's Keychain secrets for a process
// the Keychain will not answer, such as one in an SSH session. The agent runs
// in-process here over a real Unix socket in a temporary home; the Keychain is
// a fake `security` runner, and no launchd is asked.

import assert from "node:assert/strict";
import { stat } from "node:fs/promises";
import { afterEach, beforeEach, describe, it } from "node:test";

import { AGENT_FLAG, askKeys, serveKeys, socketPath } from "../src/sync/keys-agent.js";
import { readSecret, shutOut, writeSecret } from "../src/sync/secrets.js";
import { tempHome } from "./helpers.js";

/** A store in memory, as the agent's Keychain. */
function memoryStore() {
  const items = new Map();
  return {
    items,
    read: async (which) => items.get(which) ?? null,
    write: async (which, value) => {
      items.set(which, value);
    },
    remove: async (which) => {
      items.delete(which);
    },
  };
}

describe("the keys agent", () => {
  let home;
  let env;
  beforeEach(async () => {
    home = await tempHome();
    env = { HOME: home.dir, ZCLAUDE_HOME: `${home.dir}/.zclaude`, PATH: "", USER: "tester" };
  });
  afterEach(() => home.cleanup());

  it("answers read, write and remove over its socket, which only this user can open", async () => {
    const store = memoryStore();
    const serving = serveKeys({ env, store, idleMs: 300 });
    const noLaunch = async () => assert.fail("the agent was already running");
    // Wait for the socket, as a client started after it would find it.
    await askKeys(
      { op: "write", which: "vault", value: "the-key" },
      { env, start: noLaunch, sleep: async () => {} },
    ).catch(async () => askKeys({ op: "write", which: "vault", value: "the-key" }, { env, start: async () => {} }));
    assert.equal((await stat(socketPath(env))).mode & 0o777, 0o600);
    assert.equal(await askKeys({ op: "read", which: "vault" }, { env, start: noLaunch }), "the-key");
    await askKeys({ op: "remove", which: "vault" }, { env, start: noLaunch });
    assert.equal(await askKeys({ op: "read", which: "vault" }, { env, start: noLaunch }), null);
    await assert.rejects(askKeys({ op: "read", which: "passphrase" }, { env, start: noLaunch }), /no secret named/u);
    await serving;
    await assert.rejects(stat(socketPath(env)), "an idle agent takes its socket away");
  });

  it("is started when nothing answers, and asked again until it does", async () => {
    const store = memoryStore();
    store.items.set("google", "g");
    let launched = 0;
    let serving = null;
    const start = async () => {
      launched += 1;
      // Idle longer than the client's retry pause, as the real one (a minute) is.
      serving = serveKeys({ env, store, idleMs: 1000 });
    };
    assert.equal(await askKeys({ op: "read", which: "google" }, { env, start }), "g");
    assert.equal(launched, 1);
    await serving;
  });

  it("gives up with the reason when it never comes up", async () => {
    await assert.rejects(
      askKeys({ op: "read", which: "google" }, { env, start: async () => {}, sleep: async () => {}, waitMs: 500 }),
      /the keys agent did not answer \(ENOENT\)/u,
    );
  });

  it("never asks itself", async () => {
    await assert.rejects(
      askKeys({ op: "read", which: "google" }, { env: { ...env, [AGENT_FLAG]: "1" } }),
      /cannot reach/u,
    );
  });
});

describe("a secret read where the Keychain shuts the session out", () => {
  let home;
  let env;
  beforeEach(async () => {
    home = await tempHome();
    env = { HOME: home.dir, ZCLAUDE_HOME: `${home.dir}/.zclaude`, PATH: "", USER: "tester" };
  });
  afterEach(() => home.cleanup());

  /** The Keychain as an SSH session meets it. */
  const sshKeychain = async () => ({
    code: 36,
    stdout: "",
    stderr: "security: SecKeychainSearchCopyNext: User interaction is not allowed.",
  });

  it("recognises macOS's refusal, and nothing else, as being shut out", () => {
    assert.equal(shutOut(new Error("Could not write the x item: User interaction is not allowed.")), true);
    assert.equal(shutOut(new Error("add-generic-password: returned -25308")), true);
    // A read over SSH says nothing but its exit status.
    assert.equal(shutOut(new Error("Could not read the x item: security exited 36")), true);
    assert.equal(shutOut(new Error("Could not read the x item: security exited 365")), false);
    assert.equal(shutOut(new Error("The specified item could not be found")), false);
  });

  it("goes to the agent in the desktop session, and gets what is in the Keychain there", async () => {
    const store = memoryStore();
    store.items.set("vault", "vault-key");
    const serving = serveKeys({ env, store, idleMs: 300 });
    const mac = { env, platform: "darwin", security: sshKeychain };
    // The agent is already listening; askKeys only starts one when nothing answers.
    let value = null;
    for (let tries = 0; value === null && tries < 40; tries += 1)
      value = await readSecret("vault", mac).catch(() => null);
    assert.equal(value, "vault-key");
    await writeSecret("google", "token", mac);
    assert.equal(store.items.get("google"), "token", "a write lands in the desktop session's Keychain");
    await serving;
  });
});
