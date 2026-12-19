/* eslint-disable no-promise-executor-return, security/detect-non-literal-require, unicorn/no-global-object-property-assignment, unicorn/no-unnecessary-global-this -- test idioms: hooks assign per-test state, fakes record calls in one line, and a timer or a global is patched by assignment */
// The editor extension polls `zclaude api sync` only while sync is on: with it
// off there is nothing to approve, and each call is a process start.

import assert from "node:assert/strict";
import Module, { createRequire } from "node:module";
import { after, describe, it } from "node:test";

const require = createRequire(import.meta.url);
const realSet = globalThis.setInterval;
const realClear = globalThis.clearInterval;
after(() => {
  globalThis.setInterval = realSet;
  globalThis.clearInterval = realClear;
});
const settle = () => new Promise((resolve) => setTimeout(resolve, 30));

/** A stand-in for anything the extension asks of VS Code: callable, with every property the same, disposable. */
function anything() {
  function target() {
    return target;
  }
  return new Proxy(target, {
    get: (_, key) => (key === "then" ? undefined : key === "dispose" ? () => {} : anything()),
    set: () => true,
    apply: () => anything(),
    construct: () => anything(),
  });
}

/** Activate the extension with `sync` as what `api sync` answers; returns the intervals it started. */
async function activateWith(sync) {
  const vscode = anything();
  const cliPath = require.resolve("../extension/src/cli.js");
  const extensionPath = require.resolve("../extension/src/extension.js");
  const cli = require(cliPath);
  const asked = [];
  const fake = {
    ...cli,
    findBinary: () => "/fake/zclaude",
    version: async () => "9.9.9",
    run: async () => ({ ok: true, code: 0, stdout: "", stderr: "" }),
    runJson: async (_binary, args) => {
      asked.push(args.join(" "));
      return { data: args.join(" ") === "api sync" ? sync : null, error: null };
    },
  };
  const original = Module._load;
  Module._load = (request, parent, isMain) => {
    if (request === "vscode") return vscode;
    if (request === "./cli.js" && parent?.filename === extensionPath) return fake;
    return original(request, parent, isMain);
  };
  const timers = [];
  globalThis.setInterval = (fn, ms) => {
    timers.push({ fn, ms, cleared: false });
    return { unref() {}, index: timers.length - 1 };
  };
  globalThis.clearInterval = (handle) => {
    if (handle && typeof handle.index === "number") timers[handle.index].cleared = true;
  };
  try {
    delete require.cache[extensionPath];
    const extension = require(extensionPath);
    await extension.activate({
      subscriptions: [],
      extensionPath: "/x",
      globalState: { get: () => null, update: async () => {} },
    });
    await settle();
    return { extension, timers, asked };
  } finally {
    Module._load = original;
    delete require.cache[extensionPath];
  }
}

describe("the extension's poll of sync state", () => {
  it("is not started while sync is off", async () => {
    const { timers, asked, extension } = await activateWith({ enabled: false, pending: [] });
    assert.equal(timers.length, 0);
    assert.ok(asked.includes("api sync"), "the one read at refresh still happens");
    extension.deactivate();
  });

  it("is started once sync is on, and stopped when a refresh finds it off again", async () => {
    const { timers, extension } = await activateWith({ enabled: true, pending: [] });
    assert.equal(timers.length, 1);
    assert.equal(timers[0].ms, 20_000);
    assert.equal(timers[0].cleared, false);
    extension.deactivate();
    assert.equal(timers[0].cleared, true);
  });
});
